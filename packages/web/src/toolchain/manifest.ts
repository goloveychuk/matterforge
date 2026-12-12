/**
 * `device_manifest.o` emitter (DESIGN.md §2.1): an ELF32 RISC-V relocatable object equivalent to
 *
 *   const mf_cluster_reg_t g_device_clusters[] = { { 0x0006, "on_off", wrap_on_off }, ... };
 *   const uint32_t g_device_cluster_count = N;
 *
 * A TypeScript port of crates/mf-linker `emit_device_manifest` (byte-identical output), used when crates/mf-wasm
 * is not integrated. Its undefined `wrap_*` references are what make `ld --gc-sections` keep exactly the device's
 * cluster wrappers out of libcluster_wrappers.a.
 */

export interface ClusterWrapper {
    slug: string;
    cluster_id: number;
    symbol: string;
}

/** The 12 starter clusters (DESIGN.md §2.1); SDKs ship the same table in sdk-manifest.json `cluster_wrappers`. */
export const STARTER_CLUSTERS: readonly ClusterWrapper[] = [
    { slug: "temperature_measurement", cluster_id: 0x0402, symbol: "wrap_temp_sensor" },
    { slug: "relative_humidity_measurement", cluster_id: 0x0405, symbol: "wrap_humidity_sensor" },
    { slug: "occupancy_sensing", cluster_id: 0x0406, symbol: "wrap_occupancy_sensor" },
    { slug: "on_off", cluster_id: 0x0006, symbol: "wrap_on_off" },
    { slug: "level_control", cluster_id: 0x0008, symbol: "wrap_level_control" },
    { slug: "color_control", cluster_id: 0x0300, symbol: "wrap_color_control" },
    { slug: "window_covering", cluster_id: 0x0102, symbol: "wrap_window_covering" },
    { slug: "fan_control", cluster_id: 0x0202, symbol: "wrap_fan_control" },
    { slug: "thermostat", cluster_id: 0x0201, symbol: "wrap_thermostat" },
    { slug: "door_lock", cluster_id: 0x0101, symbol: "wrap_door_lock" },
    { slug: "electrical_power_measurement", cluster_id: 0x0090, symbol: "wrap_elec_power" },
    { slug: "switch_cluster", cluster_id: 0x003b, symbol: "wrap_switch" },
];

const EM_RISCV = 243;
const EF_RISCV_RVC = 0x1;
const R_RISCV_32 = 1;
const ENTRY_SIZE = 12;
const SHT_PROGBITS = 1;
const SHT_SYMTAB = 2;
const SHT_STRTAB = 3;
const SHT_RELA = 4;
const SHF_ALLOC = 0x2;
const SHF_MERGE = 0x10;
const SHF_STRINGS = 0x20;
const SHF_INFO_LINK = 0x40;
const STB_LOCAL = 0;
const STB_GLOBAL = 1;
const STT_NOTYPE = 0;
const STT_OBJECT = 1;
const STT_SECTION = 3;
const IDX_MANIFEST = 1;
const IDX_COUNT = 3;
const IDX_STR = 4;
const IDX_SYMTAB = 5;
const IDX_STRTAB = 6;
const IDX_SHSTRTAB = 7;
const SECTION_COUNT = 8;

const enc = new TextEncoder();

class Bytes {
    data: number[] = [];

    u16(x: number) {
        this.data.push(x & 0xff, (x >>> 8) & 0xff);
    }

    u32(x: number) {
        this.data.push(x & 0xff, (x >>> 8) & 0xff, (x >>> 16) & 0xff, (x >>> 24) & 0xff);
    }
}

class StrTab {
    data: number[];

    constructor(leadingNul: boolean) {
        this.data = leadingNul ? [0] : [];
    }

    add(s: string): number {
        const needle = [...enc.encode(s), 0];
        outer: for (let pos = 0; pos + needle.length <= this.data.length; pos++) {
            for (let j = 0; j < needle.length; j++) {
                if (this.data[pos + j] !== needle[j]) {
                    continue outer;
                }
            }
            return pos;
        }
        const off = this.data.length;
        this.data.push(...needle);
        return off;
    }
}

/** Deduplicated registry entries for `clusterIds`, sorted by cluster ID; throws on clusters the SDK cannot link. */
export function manifestClusters(clusterIds: Iterable<number>, table: readonly ClusterWrapper[] = STARTER_CLUSTERS): ClusterWrapper[] {
    const defs: ClusterWrapper[] = [];
    for (const id of clusterIds) {
        const def = table.find(c => c.cluster_id === id);
        if (!def) {
            throw new Error(`cluster 0x${id.toString(16).padStart(4, "0")} has no wrapper in this SDK`);
        }
        if (!defs.includes(def)) {
            defs.push(def);
        }
    }
    return defs.sort((a, b) => a.cluster_id - b.cluster_id);
}

export function emitDeviceManifest(clusterIds: Iterable<number>, table: readonly ClusterWrapper[] = STARTER_CLUSTERS): Uint8Array {
    const clusters = manifestClusters(clusterIds, table);
    const n = clusters.length;

    const names = new StrTab(false);
    const nameOffsets = clusters.map(c => names.add(c.slug));

    const manifest = new Bytes();
    for (const c of clusters) {
        manifest.u32(c.cluster_id);
        manifest.u32(0);
        manifest.u32(0);
    }
    const count = new Bytes();
    count.u32(n);

    // symbols: null + the `.str` section symbol (locals), then the globals
    const strtab = new StrTab(true);
    const syms: { name: number; value: number; size: number; info: number; shndx: number }[] = [
        { name: 0, value: 0, size: 0, info: 0, shndx: 0 },
        { name: 0, value: 0, size: 0, info: (STB_LOCAL << 4) | STT_SECTION, shndx: IDX_STR },
    ];
    const strSectionSym = 1;
    const firstGlobal = syms.length;
    syms.push({ name: strtab.add("g_device_clusters"), value: 0, size: n * ENTRY_SIZE, info: (STB_GLOBAL << 4) | STT_OBJECT, shndx: IDX_MANIFEST });
    syms.push({ name: strtab.add("g_device_cluster_count"), value: 0, size: 4, info: (STB_GLOBAL << 4) | STT_OBJECT, shndx: IDX_COUNT });
    const wrapSyms: number[] = [];
    for (const c of clusters) {
        wrapSyms.push(syms.length);
        syms.push({ name: strtab.add(c.symbol), value: 0, size: 0, info: (STB_GLOBAL << 4) | STT_NOTYPE, shndx: 0 });
    }
    const symtab = new Bytes();
    for (const s of syms) {
        symtab.u32(s.name);
        symtab.u32(s.value);
        symtab.u32(s.size);
        symtab.data.push(s.info, 0);
        symtab.u16(s.shndx);
    }

    // name -> .str section symbol + offset, create_fn -> wrap_*
    const rela = new Bytes();
    clusters.forEach((_, i) => {
        const base = i * ENTRY_SIZE;
        rela.u32(base + 4);
        rela.u32((strSectionSym << 8) | R_RISCV_32);
        rela.u32(nameOffsets[i]);
        rela.u32(base + 8);
        rela.u32((wrapSyms[i] << 8) | R_RISCV_32);
        rela.u32(0);
    });

    // section names: longest first so suffixes are shared
    const shstrtab = new StrTab(true);
    for (const name of [".rela.rodata.device_manifest", ".rodata.device_manifest.count", ".rodata.device_manifest.str", ".shstrtab", ".symtab"]) {
        shstrtab.add(name);
    }
    const shstrtabName = shstrtab.add(".shstrtab");
    const sections = [
        { name: shstrtab.add(".rodata.device_manifest"), type: SHT_PROGBITS, flags: SHF_ALLOC, data: manifest.data, link: 0, info: 0, align: 4, entsize: 0 },
        { name: shstrtab.add(".rela.rodata.device_manifest"), type: SHT_RELA, flags: SHF_INFO_LINK, data: rela.data, link: IDX_SYMTAB, info: IDX_MANIFEST, align: 4, entsize: 12 },
        { name: shstrtab.add(".rodata.device_manifest.count"), type: SHT_PROGBITS, flags: SHF_ALLOC, data: count.data, link: 0, info: 0, align: 4, entsize: 0 },
        { name: shstrtab.add(".rodata.device_manifest.str"), type: SHT_PROGBITS, flags: SHF_ALLOC | SHF_MERGE | SHF_STRINGS, data: names.data, link: 0, info: 0, align: 1, entsize: 1 },
        { name: shstrtab.add(".symtab"), type: SHT_SYMTAB, flags: 0, data: symtab.data, link: IDX_STRTAB, info: firstGlobal, align: 4, entsize: 16 },
        { name: shstrtab.add(".strtab"), type: SHT_STRTAB, flags: 0, data: strtab.data, link: 0, info: 0, align: 1, entsize: 0 },
        { name: shstrtabName, type: SHT_STRTAB, flags: 0, data: shstrtab.data, link: 0, info: 0, align: 1, entsize: 0 },
    ];

    // layout: ELF header, aligned section payloads, 4-aligned section header table
    const out = new Bytes();
    out.data.length = 52;
    out.data.fill(0);
    const offsets: number[] = [];
    for (const s of sections) {
        while (out.data.length % Math.max(1, s.align)) {
            out.data.push(0);
        }
        offsets.push(out.data.length);
        out.data.push(...s.data);
    }
    while (out.data.length % 4) {
        out.data.push(0);
    }
    const shoff = out.data.length;
    out.data.push(...new Array<number>(40).fill(0));
    sections.forEach((s, i) => {
        out.u32(s.name);
        out.u32(s.type);
        out.u32(s.flags);
        out.u32(0);
        out.u32(offsets[i]);
        out.u32(s.data.length);
        out.u32(s.link);
        out.u32(s.info);
        out.u32(s.align);
        out.u32(s.entsize);
    });

    const eh = new Bytes();
    eh.data.push(0x7f, 0x45, 0x4c, 0x46, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    eh.u16(1); // ET_REL
    eh.u16(EM_RISCV);
    eh.u32(1);
    eh.u32(0);
    eh.u32(0);
    eh.u32(shoff);
    eh.u32(EF_RISCV_RVC);
    eh.u16(52);
    eh.u16(0);
    eh.u16(0);
    eh.u16(40);
    eh.u16(SECTION_COUNT);
    eh.u16(IDX_SHSTRTAB);
    const bytes = new Uint8Array(out.data);
    bytes.set(eh.data, 0);
    return bytes;
}
