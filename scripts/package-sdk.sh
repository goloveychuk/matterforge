#!/usr/bin/env bash
# Packages the link-only MatterForge SDK for one <chip>-<radio> from the cached Core build.
#
#   scripts/package-sdk.sh <sdk>          <mcu>-<radio>[-debug], e.g. esp32c6-wifi | esp32c6-thread-mtd-debug
#                                         (valid names: scripts/sdk-matrix.sh --names)
#
# 1. runs scripts/build-core.sh <sdk> (incremental; SKIP_BUILD=1 to reuse the existing /build/core-<sdk>)
# 2. extracts the exact ELF link of that build into dist/sdks/<sdk>/ (git-ignored):
#      lib/*.a            every archive the link uses, `riscv32-esp-elf-strip -g -D`
#      obj/*.o            loose objects of the link (project_elf_src), stripped
#      ld/*.ld            all linker scripts (-T + INCLUDE closure); link.rsp adds `-L ld`
#      link.rsp           pure riscv32-esp-elf-ld flags, one per line, paths relative to the SDK root;
#                         the line `manifest/device_manifest.o` is the device_manifest.o slot (placed before the
#                         first archive so its wrap_* references pull members out of libcluster_wrappers.a)
#      manifest/device_manifest.o        placeholder object without symbols (weak empty manifest applies);
#                                        replace the file or rewrite that line with the real device_manifest.o
#      tests/device_manifest_all12.{c,o} golden manifest selecting all 12 starter wrappers
#      bin/riscv32-esp-elf-ld            the container's GNU ld (Linux binary; see sdk-manifest.json "ld")
#      bootloader.bin partition-table.bin ota_data_initial.bin partitions_4mb.csv
#      sdk-manifest.json                 chip, radio, stdlib_fingerprint, mquickjs_bc_version, abi_version,
#                                        bin_bytes, ld_rel_path, elf2image + flash layout, wrapper table,
#                                        OTA capabilities (Matter BDX, HTTP POST /api/ota, envelopes, cluster bits),
#                                        VM capacities (vm.arena_bytes / bytecode_max_bytes / bytecode_storage),
#                                        limits.max_device_endpoints and the optional firmware features (light_link,
#                                        ac_dimmer), all read from the build's sdkconfig
# 3. verifies in a fresh network-less container that only sees the SDK directory:
#      cd dist/sdks/<sdk> && bin/riscv32-esp-elf-ld @link.rsp -o firmware.elf
#    reproduces the Core image byte-for-byte (elf2image), and that the all-12 manifest relinks and fits ota_0.
#    Results: dist/sdks/<sdk>/verify.json
#
# Uses the same image (IDF_IMAGE) and persistent named volumes as scripts/build-core.sh and never deletes them
# (or the MF_CACHE_DIR host directories when that is set, like scripts/build-core.sh).
set -euo pipefail

main() {
    ROOT="$(cd "$(dirname "$0")/.." && pwd)"
    IMAGE="${IDF_IMAGE:-espressif/idf:v5.5.3}"
    local sdk radio chip dist
    sdk="${1:?usage: package-sdk.sh <mcu>-<radio>[-debug]  (see scripts/sdk-matrix.sh --names)}"
    "$ROOT/scripts/sdk-matrix.sh" --check "$sdk" || { echo "unknown sdk: $sdk" >&2; exit 2; }
    chip="${sdk%%-*}"
    radio="${sdk#*-}"
    radio="${radio%-debug}"

    if [[ -z "${SKIP_BUILD:-}" ]]; then
        "$ROOT/scripts/build-core.sh" "$sdk"
    fi

    dist="$ROOT/dist/sdks/$sdk"
    mkdir -p "$ROOT/dist/sdks"
    printf '*\n' >"$ROOT/dist/sdks/.gitignore" # build output: never committed
    rm -rf "$dist"
    mkdir -p "$dist"

    local build_mounts
    if [[ -n "${MF_CACHE_DIR:-}" ]]; then
        build_mounts=(-v "$MF_CACHE_DIR/build":/build
            -v "$MF_CACHE_DIR/build/core_managed_components":/project/firmware/core/managed_components)
    else
        build_mounts=(-v matterforge-build:/build
            --mount "type=volume,src=matterforge-build,dst=/project/firmware/core/managed_components,volume-subpath=core_managed_components")
    fi

    echo ">> packaging /build/core-$sdk -> dist/sdks/$sdk"
    docker run --rm -i \
        -v "$ROOT":/project \
        "${build_mounts[@]}" \
        -e B="/build/core-$sdk" -e SDK="$sdk" -e CHIP="$chip" -e RADIO="$radio" -e SDKDIR="/project/dist/sdks/$sdk" \
        "$IMAGE" python - <<<"$(package_py)"

    echo ">> verifying standalone relink (container sees only dist/sdks/$sdk)"
    docker run --rm --network none --entrypoint /bin/bash \
        -v "$dist":/sdk \
        --tmpfs /work:exec,size=512m \
        "$IMAGE" -c '
set -euo pipefail
export PATH=/usr/bin:/bin
esptool() { /opt/esp/python_env/idf5.5_py3.12_env/bin/python -m esptool "$@" >/dev/null; }
cd /sdk
grep -q "^/" link.rsp && { echo "absolute path leaked into link.rsp"; exit 1; }

t0=$(date +%s%N)
./bin/riscv32-esp-elf-ld @link.rsp -o /work/core.elf
t1=$(date +%s%N)
sed "s#^manifest/device_manifest.o\$#tests/device_manifest_all12.o#" link.rsp >/work/link12.rsp
./bin/riscv32-esp-elf-ld @/work/link12.rsp -o /work/all12.elf -Map=/work/all12.map
t2=$(date +%s%N)
# Link-time treeshaking: the empty manifest keeps no wrapper, the golden one keeps all 12
./bin/riscv32-esp-elf-ld @link.rsp -o /work/core2.elf -Map=/work/core.map
core_wrappers=$(grep -c "^ *\.text\.wrap_" /work/core.map || true)
all12_wrappers=$(grep -c "^ *\.text\.wrap_" /work/all12.map || true)

full=$(python3 -c "import json;print(\" \".join(json.load(open(\"sdk-manifest.json\"))[\"elf2image\"][\"args\"]))")
esptool --chip '"$chip"' elf2image $full -o /work/core.bin /work/core.elf
esptool --chip '"$chip"' elf2image $full -o /work/ref.bin reference/matterforge_core.elf
esptool --chip '"$chip"' elf2image $full -o /work/all12.bin /work/all12.elf

# Same image as the IDF build? Every byte must match except the 32-byte app_elf_sha256 field (strip -g changes
# the ELF file, not its loadable content) and the checksum + SHA-256 digest esptool derives from it; that field
# must hold the SHA-256 of each respective ELF.
identical=$(python3 - <<PYCHK
import hashlib
a, b = open("/work/core.bin", "rb").read(), open("/work/ref.bin", "rb").read()
off = 0xb0
diff = [i for i in range(min(len(a), len(b))) if a[i] != b[i]]
ok = len(a) == len(b) and all(off <= i < off + 32 or i >= len(a) - 33 for i in diff)
ok = ok and a[off:off + 32] == hashlib.sha256(open("/work/core.elf", "rb").read()).digest()
ok = ok and b[off:off + 32] == hashlib.sha256(open("reference/matterforge_core.elf", "rb").read()).digest()
print("true" if ok else "false")
PYCHK
)
differing_bytes=$( (cmp -l /work/core.bin /work/ref.bin || true) | wc -l)
core_bytes=$(stat -c %s /work/core.bin); all12_bytes=$(stat -c %s /work/all12.bin)
slot=$((0x1E0000))
cat >verify.json <<EOF
{
  "standalone_ld": "bin/riscv32-esp-elf-ld @link.rsp -o firmware.elf (cwd = SDK root, network none, no ESP-IDF)",
  "core_relink_ms": $(( (t1 - t0) / 1000000 )),
  "core_relink_bin_bytes": $core_bytes,
  "core_relink_identical_to_idf_build": $identical,
  "core_relink_differing_bytes": $differing_bytes,
  "core_relink_differing_bytes_note": "app_elf_sha256 field at 0xb0 (32) + image checksum/digest (33)",
  "core_wrappers_linked": $core_wrappers,
  "all12_wrappers_linked": $all12_wrappers,
  "all12_relink_ms": $(( (t2 - t1) / 1000000 )),
  "all12_bin_bytes": $all12_bytes,
  "ota_slot_bytes": $slot,
  "all12_headroom_bytes": $(( slot - all12_bytes ))
}
EOF
cat verify.json
(( all12_bytes <= slot )) || { echo "all-12 image does not fit ota_0"; exit 1; }
[[ $identical == true ]] || { echo "relinked image differs from the IDF build"; exit 1; }
'
    rm -rf "$dist/reference"
    echo ">> SDK ready: dist/sdks/$sdk ($(du -sh "$dist" | cut -f1))"
}

# Packaging step, executed by the IDF container's python (paths are container paths)
package_py() {
    cat <<'__PACKAGE_PY__'
import glob
import hashlib
import json
import os
import platform
import re
import shlex
import shutil
import subprocess

B, SDK, CHIP, RADIO, OUT = (os.environ[k] for k in ("B", "SDK", "CHIP", "RADIO", "SDKDIR"))
TOOLS = os.path.dirname(os.path.realpath(shutil.which("riscv32-esp-elf-ld")))
LD, STRIP, GCC, NM = (os.path.join(TOOLS, f"riscv32-esp-elf-{t}") for t in ("ld", "strip", "gcc", "nm"))
MANIFEST_SLOT = "manifest/device_manifest.o"
WRAPPERS = [
    ("temperature_measurement", 0x0402, "wrap_temp_sensor"),
    ("relative_humidity_measurement", 0x0405, "wrap_humidity_sensor"),
    ("occupancy_sensing", 0x0406, "wrap_occupancy_sensor"),
    ("on_off", 0x0006, "wrap_on_off"),
    ("level_control", 0x0008, "wrap_level_control"),
    ("color_control", 0x0300, "wrap_color_control"),
    ("window_covering", 0x0102, "wrap_window_covering"),
    ("fan_control", 0x0202, "wrap_fan_control"),
    ("thermostat", 0x0201, "wrap_thermostat"),
    ("door_lock", 0x0101, "wrap_door_lock"),
    ("electrical_power_measurement", 0x0090, "wrap_elec_power"),
    ("switch_cluster", 0x003B, "wrap_switch"),
]

os.chdir(B)


def run(*args, **kw):
    return subprocess.run(args, check=True, capture_output=True, text=True, **kw).stdout


# ---- 1. the exact ELF link of the build, as the gcc driver hands it to collect2/ld
cmd = run("ninja", "-t", "commands", "matterforge_core.elf").strip().splitlines()[-1].strip()
cmd = re.sub(r"^:\s*&&\s*", "", cmd)
cmd = re.sub(r"\s*&&\s*:$", "", cmd)
driver = subprocess.run(shlex.split(cmd) + ["-###"], capture_output=True, text=True)
collect2 = next(l for l in driver.stderr.splitlines() if "collect2" in l)
args = shlex.split(collect2)[1:]

search = []  # -L directories in order
i = 0
while i < len(args):
    a = args[i]
    if a == "-L":
        search.append(os.path.abspath(args[i + 1]))
        i += 1
    elif a.startswith("-L"):
        search.append(os.path.abspath(a[2:]))
    i += 1

for sub in ("lib", "obj", "ld", "bin", "manifest", "tests", "reference"):
    os.makedirs(os.path.join(OUT, sub), exist_ok=True)

placed = {}  # realpath -> sdk-relative path
used = set()


def place(src, sub):
    real = os.path.realpath(src)
    if real in placed:
        return placed[real]
    base = os.path.basename(src)
    stem, ext = os.path.splitext(base)
    dest, n = f"{sub}/{base}", 1
    while dest in used:
        dest, n = f"{sub}/{stem}.{n}{ext}", n + 1
    used.add(dest)
    shutil.copy2(real, os.path.join(OUT, dest))
    placed[real] = dest
    return dest


def find_in_search(name):
    for d in search:
        p = os.path.join(d, name)
        if os.path.isfile(p):
            return p
    raise SystemExit(f"cannot resolve {name} in -L dirs")


rsp = []
emitted_L = False
manifest_inserted = False
TWO_ARG = {"-u", "--undefined", "-z", "-m", "-e", "--entry", "--defsym", "--wrap", "-y", "-a"}
i = 0
while i < len(args):
    a = args[i]
    nxt = args[i + 1] if i + 1 < len(args) else None
    if a in ("-fno-lto", "--cref") or a.startswith("--sysroot") or a.startswith("-plugin-opt") or \
            a.startswith("--Map") or a.startswith("-Map"):
        pass
    elif a == "-plugin" or a == "-o":
        i += 1
    elif a == "-L" or a.startswith("-L"):
        if a == "-L":
            i += 1
        if not emitted_L:
            rsp += ["-L", "ld"]
            emitted_L = True
    elif a == "-T" or (a.startswith("-T") and len(a) > 2):
        name = nxt if a == "-T" else a[2:]
        if a == "-T":
            i += 1
        path = name if os.path.isfile(name) else find_in_search(name)
        rsp += ["-T", place(path, "ld")]
    elif a.startswith("-l"):
        name = a[2:]
        path = find_in_search(name[1:] if name.startswith(":") else f"lib{name}.a")
        rsp.append(place(path, "lib"))
    elif a in TWO_ARG:
        rsp += [a, nxt]
        i += 1
    elif not a.startswith("-") and a.endswith(".a"):
        if not manifest_inserted:
            rsp.append(MANIFEST_SLOT)
            manifest_inserted = True
        rsp.append(place(a, "lib"))
    elif not a.startswith("-") and (a.endswith(".o") or a.endswith(".obj")):
        rsp.append(place(a, "obj"))
    else:
        rsp.append(a)
    i += 1
assert manifest_inserted, "no archive in the link line?"

# Every linker script reachable through -L (ld resolves INCLUDE via the search path): copy the IDF/build ones,
# first match wins exactly like ld's own search order.
for d in search:
    if d.startswith("/opt/esp/tools/"):
        continue
    for p in sorted(glob.glob(os.path.join(d, "*.ld"))):
        if f"ld/{os.path.basename(p)}" not in used:
            place(p, "ld")
for p in glob.glob(os.path.join(OUT, "ld", "*.ld")):
    for inc in re.findall(r"^\s*INCLUDE\s+([^\s;]+)", open(p).read(), re.M):
        if not os.path.isfile(os.path.join(OUT, "ld", inc)):
            raise SystemExit(f"{os.path.basename(p)} INCLUDEs missing {inc}")

# ---- 2. strip debug info (archives keep their symbol tables; -D = deterministic member headers)
archives = sorted(glob.glob(os.path.join(OUT, "lib", "*.a")))
objects = sorted(glob.glob(os.path.join(OUT, "obj", "*")))
raw_bytes = sum(os.path.getsize(p) for p in archives + objects)
subprocess.run([STRIP, "-g", "-D"] + archives + objects, check=True)
stripped_bytes = sum(os.path.getsize(p) for p in archives + objects)

# ---- 3. manifest objects (what crates/mf-linker emits: ELF32 RISC-V, e_flags = RVC | soft-float)
def compile_manifest(name, entries):
    src = os.path.join(OUT, name + ".c")
    lines = ["/* Generated by scripts/package-sdk.sh: reference device_manifest.o (DESIGN.md 2.1) */",
             '#include "mf_abi.h"']
    for _, _, sym in entries:
        lines.append(f"extern void *{sym}(void *endpoint, void *config);")
    for idx, (slug, _, _) in enumerate(entries):
        lines.append(f'static const char s{idx}[] __attribute__((section(".rodata.device_manifest.str"))) = "{slug}";')
    body = ",\n".join(f"    {{0x{cid:04X}, s{idx}, {sym}}}" for idx, (_, cid, sym) in enumerate(entries))
    lines.append(f"const mf_cluster_reg_t g_device_clusters[{max(len(entries), 1)}] "
                 f'__attribute__((section(".rodata.device_manifest"))) = {{\n{body or "    {0, 0, 0}"}\n}};')
    lines.append(f'const uint32_t g_device_cluster_count __attribute__((section(".rodata.device_manifest"))) = '
                 f"{len(entries)};")
    open(src, "w").write("\n".join(lines) + "\n")
    obj = os.path.join(OUT, name + ".o")
    subprocess.run([GCC, "-march=rv32imac_zicsr_zifencei", "-mabi=ilp32", "-Os", "-g0", "-fno-common",
                    "-I/project/shared/include", "-c", src, "-o", obj], check=True)
    return obj


# Default slot content: an object without symbols, so core_dispatch.cpp's weak empty manifest applies and
# `ld @link.rsp` reproduces the Core image of the IDF build byte-for-byte.
with open(os.path.join(OUT, "manifest/device_manifest.c"), "w") as f:
    f.write("/* placeholder: replace with the device_manifest.o generated by crates/mf-linker */\n")
subprocess.run([GCC, "-march=rv32imac_zicsr_zifencei", "-mabi=ilp32", "-g0", "-c",
                os.path.join(OUT, "manifest/device_manifest.c"), "-o", os.path.join(OUT, MANIFEST_SLOT)], check=True)
os.remove(os.path.join(OUT, "manifest/device_manifest.c"))
compile_manifest("tests/device_manifest_all12", WRAPPERS)

# ---- 4. link.rsp, flash images, ld binary
with open(os.path.join(OUT, "link.rsp"), "w") as f:
    f.write("\n".join(shlex.quote(a) for a in rsp) + "\n")

for src, dst in (("bootloader/bootloader.bin", "bootloader.bin"),
                 ("partition_table/partition-table.bin", "partition-table.bin"),
                 ("ota_data_initial.bin", "ota_data_initial.bin")):
    shutil.copy2(os.path.join(B, src), os.path.join(OUT, dst))
shutil.copy2("/project/firmware/core/partitions_4mb.csv", OUT)
# reference ELF for the verification step only (removed afterwards)
shutil.copy2(os.path.join(B, "matterforge_core.elf"), os.path.join(OUT, "reference"))

ld_real = os.path.realpath(LD)
shutil.copy2(ld_real, os.path.join(OUT, "bin/riscv32-esp-elf-ld"))
ld_bytes = open(ld_real, "rb").read()
ld_version = run(LD, "--version").splitlines()[0]

# ---- 5. sdk-manifest.json
fp = open("/project/shared/mquickjs/generated/mf_stdlib_fingerprint.txt").read().strip()
abi = int(re.search(r"MF_LOGIC_ABI_VERSION\s+(0x[0-9A-Fa-f]+)u", open("/project/shared/include/mf_abi.h").read()).group(1), 16)
bc_ver = int(re.search(r"MF_MQJS_BC_VERSION\s+(0x[0-9A-Fa-f]+)u",
                       open("/project/firmware/core/components/logic_loader/include/mf_logic.h").read()).group(1), 16)
ninja_txt = open(os.path.join(B, "build.ninja")).read()
e2i = shlex.split(re.search(r"elf2image (.*?) -o ", ninja_txt).group(1))
flasher = json.load(open(os.path.join(B, "flasher_args.json")))
sdkconfig = open(os.path.join(B, "sdkconfig")).read()


def kconfig(name, default=None):
    m = re.search(rf"^CONFIG_{name}=(.*)$", sdkconfig, re.M)
    return m.group(1).strip('"') if m else default


http_ota = kconfig("MF_LOGIC_HTTP_ENABLE") == "y"
idf_ver = re.search(r'IDF_VER=\\?"([^"\\]+)', ninja_txt)
esp_matter_ver = re.search(r"espressif/esp_matter:\n(?:.*\n)*?    version: ([\d.]+)",
                           open(f"/project/firmware/core/dependencies.lock.{CHIP}").read())
bin_bytes = os.path.getsize(os.path.join(B, "matterforge_core.bin"))

manifest = {
    "schema": 1,
    "sdk": SDK,
    "chip": CHIP,
    "radio": RADIO,
    "idf_version": idf_ver.group(1) if idf_ver else None,
    "esp_matter_version": esp_matter_ver.group(1) if esp_matter_ver else None,
    "abi_version": abi,
    "abi_version_str": f"{abi >> 16}.{abi & 0xFFFF}",
    "mquickjs_bc_version": bc_ver,
    "stdlib_fingerprint": fp,
    "bin_bytes": bin_bytes,
    "ota_slot_bytes": 0x1E0000,
    "link_rsp": "link.rsp",
    "link_cwd": ".",
    "link_usage": "cd <sdk> && <ld> @link.rsp -o <out>.elf [-Map=<out>.map]; replace the 'manifest/device_manifest.o' "
                  "line of link.rsp (or the file) with the generated device_manifest.o",
    "manifest_placeholder": MANIFEST_SLOT,
    "ld_rel_path": "bin/riscv32-esp-elf-ld",
    "ld": {
        "version": ld_version,
        "binary_host": f"linux-{platform.machine()}",
        "binary_bytes": len(ld_bytes),
        "binary_sha256": hashlib.sha256(ld_bytes).hexdigest(),
        "note": "Linux binary extracted from espressif/idf:v5.5.3; on other hosts use a GNU ld build of the same "
                "version (" + ld_version.split()[-1] + ", riscv32-esp-elf target)",
    },
    "elf2image": {
        "chip": CHIP,
        "args": e2i,
    },
    "flash": {
        "settings": flasher["flash_settings"],
        "files": {
            "bootloader.bin": flasher["bootloader"]["offset"],
            "partition-table.bin": flasher["partition-table"]["offset"],
            "ota_data_initial.bin": flasher["otadata"]["offset"],
            "firmware.bin": flasher["app"]["offset"],
        },
        "logic_slots": {"logic_a": "0x3E0000", "logic_b": "0x3F0000", "size": "0x10000", "subtype": "0x41"},
    },
    "cluster_wrappers": [{"slug": s, "cluster_id": c, "symbol": w, "mask_bit": i}
                         for i, (s, c, w) in enumerate(WRAPPERS)],
    "ota": {
        "envelopes": ["MTLG", "MFFW", "MFOT"],
        "envelope_header_len": 128,
        "signed_offset": 72,
        "chip_id": int(kconfig("IDF_FIRMWARE_CHIP_ID", "0"), 0),
        "vendor_id": int(kconfig("DEVICE_VENDOR_ID", "0"), 0),
        "default_product_id": int(kconfig("DEVICE_PRODUCT_ID", "0"), 0),
        "matter_bdx": kconfig("ENABLE_OTA_REQUESTOR") == "y",
        "matter_software_version": "NVS mf_ota/sw_ver = last applied ota_seq (default 1)",
        "http": {"enabled": http_ota, "port": int(kconfig("MF_LOGIC_HTTP_PORT", "80")) if http_ota else None,
                 "routes": ["GET /api/status", "POST /api/ota", "POST /api/logic", "OPTIONS /api/*"] if http_ota else [],
                 "cors": http_ota},
        "health_gate_ms": int(kconfig("MF_LOGIC_HEALTH_GATE_MS", "30000")),
    },
    # Capacities the firmware was built with (components/mquickjs_rt/Kconfig): the CLI / web IDE reject bundles that
    # exceed them instead of letting the device roll them back at load time
    "vm": {
        "arena_bytes": int(kconfig("MF_VM_ARENA_SIZE", "32768")),
        "bytecode_max_bytes": int(kconfig("MF_VM_BC_MAX_SIZE", "40960")),
        "bytecode_storage": "heap" if kconfig("MF_VM_BC_HEAP") == "y" else "static",
    },
    "limits": {
        # MF_MAX_ENDPOINTS (main/mf_core.h) = ESP_MATTER_MAX_DYNAMIC_ENDPOINT_COUNT - root EP0 - aggregator EP1
        "max_device_endpoints": int(kconfig("ESP_MATTER_MAX_DYNAMIC_ENDPOINT_COUNT", "16")) - 2,
    },
    # Optional firmware features (DESIGN.md 2.2): the CLI / web IDE refuse a device that needs one this SDK lacks
    "features": ["light_link"] + (["ac_dimmer"] if kconfig("SOC_MCPWM_SUPPORTED") == "y" else []),
    "contents": {
        "archives": len(archives),
        "objects": len(objects),
        "linker_scripts": len(glob.glob(os.path.join(OUT, "ld", "*.ld"))),
        "archive_bytes_unstripped": raw_bytes,
        "archive_bytes_stripped": stripped_bytes,
    },
    "sdkconfig": {k: v for k, v in re.findall(r"^(CONFIG_(?:IDF_TARGET|OPENTHREAD_ENABLED|OPENTHREAD_MTD|"
                                              r"ENABLE_WIFI_STATION|ESP_MATTER_MAX_DYNAMIC_ENDPOINT_COUNT|"
                                              r"MF_LOGIC_HTTP_ENABLE|ENABLE_OTA_REQUESTOR|"
                                              r"DEVICE_SOFTWARE_VERSION_NUMBER))=(.*)$",
                                              sdkconfig, re.M)},
}
with open(os.path.join(OUT, "sdk-manifest.json"), "w") as f:
    json.dump(manifest, f, indent=2)
    f.write("\n")

print(f"link.rsp: {len(rsp)} args, {len(archives)} archives "
      f"({raw_bytes / 1e6:.1f} MB -> {stripped_bytes / 1e6:.1f} MB stripped), "
      f"{manifest['contents']['linker_scripts']} linker scripts, ld = {ld_version}")
__PACKAGE_PY__
}

main "$@"
