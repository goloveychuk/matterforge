//! `matterforge` — single host binary: TypeScript device DSL → signed `logic.lbc` + custom
//! ESP32 Matter firmware (compiler-free link), hot-reload push and flashing.

mod fabric;
mod ota;
mod project;
mod projects;
mod serve;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};

use mf_bundle::matter_ota::TEST_VENDOR_ID;
use mf_bundle::{
    check_compat, decode_bundle, verify_bundle, BundleError, MF_LOGIC_HEADER_LEN,
    MF_LOGIC_PARTITION_SIZE, MF_STDLIB_FINGERPRINT,
};
use mf_bundle::{MatterOtaOptions, OtaEnvelope, OtaKind, SigningKey};
use mf_js::{CheckOptions, CheckOutput, SdkSource};
use project::Project;

#[derive(Parser)]
#[command(
    name = "matterforge",
    version,
    about = "TypeScript DSL → Matter 1.6.1 firmware + hot-reloadable JS logic for ESP32"
)]
struct Cli {
    /// Always use the SDK modules embedded in this binary (ignore on-disk packages/ and node_modules).
    #[arg(long, global = true)]
    embedded_sdk: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scaffold a new project: device.ts, tsconfig.json and an Ed25519 signing key.
    Init {
        dir: PathBuf,
        /// Device name (defaults to the directory name).
        #[arg(long)]
        name: Option<String>,
        /// Overwrite existing files.
        #[arg(long)]
        force: bool,
    },
    /// Generate an Ed25519 signing keypair and print the public key for the `fctry` partition.
    Keygen {
        /// Key file (default: ./.matterforge/signing.key).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Replace an existing key (devices provisioned with the old public key will reject new bundles).
        #[arg(long)]
        force: bool,
    },
    /// Evaluate device.ts, validate the IR, generate runtime.es5.js and compile 32-bit bytecode.
    Check {
        #[command(flatten)]
        target: Target,
        /// Print a machine-readable JSON summary.
        #[arg(long)]
        json: bool,
    },
    /// `check` + signed logic.lbc, logic.ota, fctry.bin, device_manifest.o, and with an SDK:
    /// firmware.elf / firmware.bin / firmware.mffw / combo.mfot / update.ota.
    Build {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        sign: SignArgs,
        /// Prebuilt chip×radio SDK (else $MATTERFORGE_SDK or ~/.matterforge/sdk/<chip>-<radio>).
        #[arg(long)]
        sdk: Option<PathBuf>,
        /// Skip linking firmware even if an SDK is available.
        #[arg(long)]
        no_link: bool,
    },
    /// Build and send a signed OTA payload over HTTP (`POST http://<host>/api/ota`): logic.lbc
    /// (MTLG) when the device firmware already has every needed cluster and feature (per
    /// `GET /api/status`), else a relinked firmware + logic combo (MFOT).
    Push {
        /// Device host name or IP (optionally with :port or http:// prefix).
        host: String,
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        sign: SignArgs,
        /// HTTP timeout in seconds.
        #[arg(long, default_value_t = 10)]
        timeout: u64,
        /// Always send firmware + logic (MFOT), even when the device's firmware would do.
        #[arg(long)]
        force_firmware: bool,
        /// Prebuilt chip×radio SDK used when a firmware update is needed.
        #[arg(long)]
        sdk: Option<PathBuf>,
    },
    /// Inspect a CSA Matter .ota (0x1BEEF11E), MFFW, MFOT or MTLG file: headers, SHA-256 digest
    /// and Ed25519 signatures.
    OtaInfo {
        file: PathBuf,
        /// Hex Ed25519 public key to verify against.
        #[arg(long)]
        pubkey: Option<String>,
        /// Signing key file to derive the public key from.
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// Inspect a logic.lbc: header, signature, fingerprint, sections.
    Info {
        lbc: PathBuf,
        /// Hex Ed25519 public key to verify against.
        #[arg(long)]
        pubkey: Option<String>,
        /// Signing key file to derive the public key from.
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// Build + link, then flash bootloader, partition table, firmware and logic.lbc via espflash.
    Flash {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        sign: SignArgs,
        #[arg(long)]
        sdk: Option<PathBuf>,
        /// Serial port (auto-detected by espflash when omitted).
        #[arg(long)]
        port: Option<String>,
        #[arg(long)]
        baud: Option<u32>,
        /// Only write logic.lbc into the logic_a partition (no firmware link/flash). The firmware on the
        /// device must have what the logic needs.
        #[arg(long)]
        logic_only: bool,
        /// Factory reset: also erase the nvs partition (Matter fabrics, Thread network). A device that is
        /// still paired does not advertise over BLE, so this is needed before pairing it again.
        #[arg(long)]
        factory_reset: bool,
        /// Open the serial monitor afterwards.
        #[arg(long)]
        monitor: bool,
    },
    /// Update devices over Matter, on Wi-Fi and Thread, and let other apps pair with them. For devices that are in Home
    /// Assistant or Apple Home already.
    Fabric(fabric::FabricArgs),
    /// Run the web IDE on this computer, with a Devices tab that updates and shares devices over Matter.
    Serve(serve::ServeArgs),
}

#[derive(Args, Clone)]
struct Target {
    /// Device definition (default: ./device.ts).
    #[arg(default_value = "device.ts")]
    device: PathBuf,
    /// Output directory (default: <project>/.matterforge/build).
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Args, Clone)]
struct SignArgs {
    /// Ed25519 signing key (default: <project>/.matterforge/signing.key).
    #[arg(long)]
    key: Option<PathBuf>,
    /// Explicit bundle sequence number (default: monotonic, persisted in .matterforge/bundle_seq).
    #[arg(long)]
    seq: Option<u64>,
}

struct PushArgs {
    timeout: u64,
    force_firmware: bool,
    sdk: Option<PathBuf>,
}

struct FlashArgs {
    sdk: Option<PathBuf>,
    port: Option<String>,
    baud: Option<u32>,
    logic_only: bool,
    factory_reset: bool,
    monitor: bool,
}

fn main() {
    let cli = Cli::parse();
    let source = if cli.embedded_sdk {
        SdkSource::Embedded
    } else {
        SdkSource::Auto
    };
    if let Err(e) = run(cli.command, source) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cmd: Command, source: SdkSource) -> Result<()> {
    match cmd {
        Command::Init { dir, name, force } => project::init(&dir, name.as_deref(), force),
        Command::Keygen { out, force } => keygen(out, force),
        Command::Check { target, json } => {
            let out = check(&target, source)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&summary_json(&out))?);
            } else {
                print_check(&out);
            }
            Ok(())
        }
        Command::Build {
            target,
            sign,
            sdk,
            no_link,
        } => build(&target, &sign, sdk.as_deref(), no_link, source).map(|_| ()),
        Command::Push {
            host,
            target,
            sign,
            timeout,
            force_firmware,
            sdk,
        } => push(
            &host,
            &target,
            &sign,
            PushArgs {
                timeout,
                force_firmware,
                sdk,
            },
            source,
        ),
        Command::Info { lbc, pubkey, key } => info(&lbc, pubkey.as_deref(), key.as_deref()),
        Command::OtaInfo { file, pubkey, key } => {
            ota::ota_info(&file, pubkey.as_deref(), key.as_deref())
        }
        Command::Fabric(args) => fabric::run(args, source),
        Command::Serve(args) => serve::run(args),
        Command::Flash {
            target,
            sign,
            sdk,
            port,
            baud,
            logic_only,
            factory_reset,
            monitor,
        } => flash(
            &target,
            &sign,
            FlashArgs {
                sdk,
                port,
                baud,
                logic_only,
                factory_reset,
                monitor,
            },
            source,
        ),
    }
}

fn keygen(out: Option<PathBuf>, force: bool) -> Result<()> {
    let path = out.unwrap_or_else(|| PathBuf::from(project::STATE_DIR).join(project::KEY_FILE));
    if path.exists() && !force {
        let key = mf_bundle::load_signing_key(&path)?;
        println!(
            "signing key already exists: {} (use --force to replace)",
            path.display()
        );
        println!(
            "public key: {}",
            mf_bundle::verifying_key_hex(&key.verifying_key())
        );
        return Ok(());
    }
    let key = project::write_new_key(&path)?;
    println!(
        "wrote {} (+ {})",
        path.display(),
        path.with_extension("pub").display()
    );
    println!(
        "public key: {}",
        mf_bundle::verifying_key_hex(&key.verifying_key())
    );
    println!("provision it into the device `fctry` NVS partition as the 32-byte logic verify key");
    Ok(())
}

fn check(target: &Target, source: SdkSource) -> Result<CheckOutput> {
    let start = Instant::now();
    let opts = CheckOptions {
        sdk_source: source,
        out_dir: target.out.clone(),
        no_write: false,
    };
    let out = mf_js::check_device(&target.device, &opts)
        .with_context(|| format!("checking {}", target.device.display()))?;
    eprintln!(
        "checked {} in {:.0?}",
        target.device.display(),
        start.elapsed()
    );
    for warning in &out.host.warnings {
        eprintln!("warning: {warning}");
    }
    Ok(out)
}

/// The firmware features `out`'s logic cannot run without, e.g. `light_link and ac_dimmer`; `None` when any firmware will
/// do.
fn needed_features(out: &CheckOutput) -> Option<String> {
    let features = out.ir().required_sdk_features();
    (!features.is_empty()).then(|| features.join(" and "))
}

fn cluster_names(ids: &[u32]) -> Vec<String> {
    ids.iter()
        .map(|id| match mf_linker::cluster_by_id(*id) {
            Some(c) => format!("{} ({id:#06x})", c.slug),
            None => format!("{id:#06x}"),
        })
        .collect()
}

fn print_check(out: &CheckOutput) {
    let ir = out.ir();
    println!(
        "device      {} (board {}, radio {}, bridge {})",
        ir.name, ir.board, ir.radio, ir.bridge
    );
    for ep in &ir.endpoints {
        println!(
            "endpoint    #{} {:<28} {:<20} {}",
            ep.local_id,
            ep.slug,
            ep.device_type_name
                .clone()
                .unwrap_or_else(|| format!("{:#06x}", ep.device_type_id)),
            ep.clusters.join(", ")
        );
    }
    for b in &out.config.buses {
        println!("bus         #{} {}", b.bus_id, b.describe());
    }
    for l in &ir.lambdas {
        println!("lambda      {}", l.describe());
    }
    for m in &out.runtime.bundled_modules {
        println!("module      {m}");
    }
    println!("clusters    {}", cluster_names(&out.cluster_ids).join(", "));
    println!("routes      {}", out.routes.routes.len());
    println!(
        "runtime     {} ({} bytes ES5)",
        out.out_dir.join("runtime.es5.js").display(),
        out.runtime.es5.len()
    );
    println!(
        "bytecode    {} bytes (mquickjs -m32, JS_BYTECODE_VERSION {:#06x}, stdlib {})",
        out.bytecode.bytes.len(),
        out.bytecode.version,
        hex::encode(MF_STDLIB_FINGERPRINT)
    );
}

fn summary_json(out: &CheckOutput) -> serde_json::Value {
    serde_json::json!({
        "name": out.ir().name,
        "board": out.ir().board,
        "radio": out.ir().radio,
        "endpoints": out.ir().endpoints.len(),
        "buses": out.ir().buses.len(),
        "lambdas": out.ir().lambdas.len(),
        "routes": out.routes.routes.len(),
        "deviceModules": out.runtime.bundled_modules,
        "clusterIds": out.cluster_ids,
        "clusters": out.cluster_ids.iter().filter_map(|id| mf_linker::cluster_by_id(*id)).map(|c| c.slug).collect::<Vec<_>>(),
        "runtimeEs5Bytes": out.runtime.es5.len(),
        "bytecodeBytes": out.bytecode.bytes.len(),
        "bytecodeVersion": out.bytecode.version,
        "stdlibFingerprint": hex::encode(MF_STDLIB_FINGERPRINT),
        "outDir": out.out_dir,
    })
}

/// Signed `logic.lbc` plus everything needed to wrap it into OTA envelopes.
struct LogicArtifacts {
    out: CheckOutput,
    lbc: PathBuf,
    bytes: Vec<u8>,
    seq: u64,
    key: SigningKey,
}

impl LogicArtifacts {
    fn product_id(&self) -> u16 {
        mf_bundle::product_id_for_name(&self.out.ir().name)
    }

    /// The OTA sequence doubles as the Matter `SoftwareVersion` (u32).
    fn ota_seq(&self) -> Result<u32> {
        u32::try_from(self.seq).with_context(|| {
            format!(
                "sequence {} does not fit the 32-bit OTA ota_seq / Matter SoftwareVersion",
                self.seq
            )
        })
    }
}

/// Linked firmware and its signed envelopes.
struct FirmwareArtifacts {
    elf: PathBuf,
    sdk: mf_linker::SdkManifest,
    /// `firmware.bin`, `firmware.mffw`, `combo.mfot` (+ bytes) and `update.ota`, when an app
    /// image could be produced.
    images: Option<FirmwareImages>,
}

struct FirmwareImages {
    combo: PathBuf,
    combo_bytes: Vec<u8>,
}

struct BuildResult {
    logic: LogicArtifacts,
    code: mf_matter::SetupCode,
    firmware: Option<FirmwareArtifacts>,
}

/// `check` + sign `logic.lbc` (no manifest/link).
fn build_logic(target: &Target, sign: &SignArgs, source: SdkSource) -> Result<LogicArtifacts> {
    let out = check(target, source)?;
    let project = Project::new(&out.project_dir);
    let key = project.signing_key(sign.key.as_deref())?;
    let seq = match sign.seq {
        Some(s) => s,
        None => project.next_bundle_seq()?,
    };
    let bytes = out
        .logic_bundle(seq)
        .encode_signed(&key)
        .context("packing logic.lbc")?;
    let lbc = out.out_dir.join("logic.lbc");
    std::fs::write(&lbc, &bytes).with_context(|| lbc.display().to_string())?;
    println!(
        "logic.lbc   {} ({} bytes, {:.1}% of the 64 KiB slot, seq {seq}, key {}…)",
        lbc.display(),
        bytes.len(),
        bytes.len() as f64 * 100.0 / MF_LOGIC_PARTITION_SIZE as f64,
        &mf_bundle::verifying_key_hex(&key.verifying_key())[..16]
    );
    Ok(LogicArtifacts {
        out,
        lbc,
        bytes,
        seq,
        key,
    })
}

fn chip_for_board(board: &str) -> Result<String> {
    let chip = board
        .split('-')
        .next()
        .unwrap_or(board)
        .to_ascii_lowercase();
    match chip.as_str() {
        "esp32c6" | "esp32c3" | "esp32c5" | "esp32h2" | "esp32p4" | "esp32c2" | "esp32c61" => {
            Ok(chip)
        }
        "" => Ok("esp32c6".into()),
        other => bail!(
            "board `{board}`: chip `{other}` is not a RISC-V ESP32 (v1 supports esp32c6/c3/c5/h2)"
        ),
    }
}

/// Wrap a signed payload into a CSA Matter `.ota` (test VID, per-project PID).
fn write_matter_ota(path: &Path, payload: &[u8], logic: &LogicArtifacts, kind: &str) -> Result<()> {
    let seq = logic.ota_seq()?;
    let opts = MatterOtaOptions::new(
        TEST_VENDOR_ID,
        logic.product_id(),
        seq,
        &format!("{kind}-{seq}"),
    );
    let image = mf_bundle::pack_matter_ota(payload, &opts)?;
    std::fs::write(path, &image).with_context(|| path.display().to_string())?;
    println!(
        "matter ota  {} ({} bytes, VID {:#06x} PID {:#06x} SoftwareVersion {seq}, payload {kind})",
        path.display(),
        image.len(),
        opts.vendor_id,
        opts.product_id
    );
    Ok(())
}

/// `fctry.bin` (NVS v2): the logic verify key + the project's Matter ProductID, ProductName and pairing code. Returns the
/// code.
fn write_fctry(logic: &LogicArtifacts) -> Result<mf_matter::SetupCode> {
    let pubkey = logic.key.verifying_key().to_bytes();
    let pid = logic.product_id();
    let product_name = logic.out.ir().product_name();
    let (passcode, discriminator) = Project::new(&logic.out.project_dir).pairing_credentials()?;
    let bytes = mf_bundle::generate_fctry_nvs_with_commissioning(
        &pubkey,
        pid,
        Some(product_name),
        Some(passcode),
        Some(discriminator),
        None,
    )?;
    let path = logic.out.out_dir.join("fctry.bin");
    std::fs::write(&path, &bytes).with_context(|| path.display().to_string())?;
    println!(
        "fctry       {} ({} bytes NVS v2 @ 0x18000: mf/logic_pubkey, mf/product_id {pid:#06x}, mf/product_name {product_name:?})",
        path.display(),
        bytes.len()
    );
    let code = mf_matter::setup_code(
        TEST_VENDOR_ID,
        mf_bundle::DEFAULT_MATTER_PRODUCT_ID,
        passcode,
        discriminator,
    )?;
    println!("pairing     {} ({})", code.manual_code, code.qr);
    Ok(code)
}

fn write_manifest_obj(out: &CheckOutput) -> Result<PathBuf> {
    let obj_bytes = mf_linker::emit_device_manifest(out.cluster_ids.iter().copied())?;
    let obj = out.out_dir.join("device_manifest.o");
    std::fs::write(&obj, &obj_bytes)?;
    println!(
        "manifest    {} ({} bytes, clusters: {})",
        obj.display(),
        obj_bytes.len(),
        cluster_names(&out.cluster_ids).join(", ")
    );
    Ok(obj)
}

/// Reject a build that needs a feature `sdk`'s firmware lacks (AC dimmer, linked light outputs) or exceeds its capacities
/// (bytecode size, device endpoints) before anything is linked or flashed.
fn check_sdk_limits(out: &CheckOutput, sdk: &mf_linker::SdkManifest) -> Result<()> {
    sdk.check_features(&out.ir().required_sdk_features())?;
    check_sdk_capacity(out, sdk)
}

fn check_sdk_capacity(out: &CheckOutput, sdk: &mf_linker::SdkManifest) -> Result<()> {
    sdk.check_limits(out.bytecode.bytes.len(), out.ir().endpoints.len())?;
    Ok(())
}

/// Whichever SDK resolves (`--sdk`, `$MATTERFORGE_SDK`, the cache), as a stand-in for the device's firmware on the paths
/// that do not link any (`flash --logic-only`, a logic-only `push`). `None`: nothing to check against.
fn resolved_sdk(
    out: &CheckOutput,
    explicit: Option<&Path>,
) -> Result<Option<mf_linker::SdkManifest>> {
    let chip = chip_for_board(&out.ir().board)?;
    let radio = if out.ir().radio.is_empty() {
        "wifi"
    } else {
        &out.ir().radio
    };
    let sdk = mf_linker::resolve_sdk_dir(explicit, &chip, radio)
        .map(|dir| mf_linker::SdkManifest::load(&dir))
        .transpose()?;
    Ok(sdk)
}

/// Link `firmware.elf` against an SDK and produce `firmware.bin` + signed `firmware.mffw`,
/// `combo.mfot` and `update.ota`. `Ok(None)` when no SDK is available (and none was requested).
fn link_and_package(
    logic: &LogicArtifacts,
    obj: &Path,
    sdk: Option<&Path>,
    product_id: u16,
) -> Result<Option<FirmwareArtifacts>> {
    let out = &logic.out;
    let chip = chip_for_board(&out.ir().board)?;
    let radio = if out.ir().radio.is_empty() {
        "wifi".to_string()
    } else {
        out.ir().radio.clone()
    };
    let Some(sdk_dir) = mf_linker::resolve_sdk_dir(sdk, &chip, &radio) else {
        if let Some(explicit) = sdk {
            bail!(
                "no {} in {}",
                mf_linker::SDK_MANIFEST_FILE,
                explicit.display()
            );
        }
        println!("firmware    skipped (no SDK for {chip}-{radio}; pass --sdk <dir> or install one into ~/.matterforge/sdk)");
        return Ok(None);
    };
    let manifest = mf_linker::SdkManifest::load(&sdk_dir)?;
    if manifest.chip != chip {
        bail!(
            "SDK {} targets {} but the device board is {}",
            sdk_dir.display(),
            manifest.chip,
            out.ir().board
        );
    }
    check_sdk_limits(out, &manifest)?;
    let elf = out.out_dir.join("firmware.elf");
    let report = mf_linker::link_firmware(&sdk_dir, obj, &elf)?;
    println!(
        "firmware    {} ({} bytes, linked in {:.2?})",
        report.elf.display(),
        report.elf_size,
        report.duration
    );
    let bin = out.out_dir.join("firmware.bin");
    match mf_linker::elf_to_bin(&manifest, &elf, &bin, None) {
        Ok(()) => println!(
            "image       {} ({} bytes)",
            bin.display(),
            std::fs::metadata(&bin)?.len()
        ),
        Err(e @ mf_linker::LinkerError::ToolNotFound { .. }) => {
            println!("image       skipped: {e}");
            return Ok(Some(FirmwareArtifacts {
                elf,
                sdk: manifest,
                images: None,
            }));
        }
        Err(e) => return Err(e.into()),
    }

    let firmware = std::fs::read(&bin)?;
    let fw_stdlib_fp = match &manifest.stdlib_fingerprint {
        Some(fp) => hex::decode(fp.trim())
            .ok()
            .and_then(|b| <[u8; 8]>::try_from(b).ok())
            .with_context(|| format!("SDK stdlib fingerprint `{fp}` is not 8 hex bytes"))?,
        None => MF_STDLIB_FINGERPRINT,
    };
    let envelope = |kind: OtaKind, logic_bytes: Vec<u8>| -> Result<OtaEnvelope> {
        Ok(OtaEnvelope {
            kind,
            ota_seq: logic.ota_seq()?,
            chip_id: mf_bundle::chip_id_for_name(&chip)
                .with_context(|| format!("no ESP chip ID for `{chip}`"))?,
            product_id,
            fw_stdlib_fp,
            fw_cluster_mask: mf_linker::cluster_mask(out.cluster_ids.iter().copied())?,
            firmware: firmware.clone(),
            logic: logic_bytes,
        })
    };
    let mffw = envelope(OtaKind::Firmware, Vec::new())?.encode_signed(&logic.key)?;
    let mffw_path = out.out_dir.join("firmware.mffw");
    std::fs::write(&mffw_path, &mffw)?;
    let combo_bytes = envelope(OtaKind::Combo, logic.bytes.clone())?.encode_signed(&logic.key)?;
    let combo = out.out_dir.join("combo.mfot");
    std::fs::write(&combo, &combo_bytes)?;
    println!(
        "ota         {} ({} bytes MFFW), {} ({} bytes MFOT, cluster mask {:#05x})",
        mffw_path.display(),
        mffw.len(),
        combo.display(),
        combo_bytes.len(),
        mf_linker::cluster_mask(out.cluster_ids.iter().copied())?
    );
    write_matter_ota(&out.out_dir.join("update.ota"), &combo_bytes, logic, "MFOT")?;
    Ok(Some(FirmwareArtifacts {
        elf,
        sdk: manifest,
        images: Some(FirmwareImages { combo, combo_bytes }),
    }))
}

fn build(
    target: &Target,
    sign: &SignArgs,
    sdk: Option<&Path>,
    no_link: bool,
    source: SdkSource,
) -> Result<BuildResult> {
    let logic = build_logic(target, sign, source)?;
    write_matter_ota(
        &logic.out.out_dir.join("logic.ota"),
        &logic.bytes,
        &logic,
        "MTLG",
    )?;
    if let Some(features) = needed_features(&logic.out) {
        println!(
            "note        logic.ota needs a device that already runs firmware with {features}; send update.ota \
             (firmware + logic) to others"
        );
    }
    let code = write_fctry(&logic)?;
    let obj = write_manifest_obj(&logic.out)?;
    let firmware = if no_link {
        None
    } else {
        link_and_package(&logic, &obj, sdk, logic.product_id())?
    };
    Ok(BuildResult {
        logic,
        code,
        firmware,
    })
}

fn device_base_url(host: &str) -> String {
    let base = if host.starts_with("http://") || host.starts_with("https://") {
        host.to_string()
    } else {
        format!("http://{host}")
    };
    base.trim_end_matches('/').to_string()
}

fn push(
    host: &str,
    target: &Target,
    sign: &SignArgs,
    args: PushArgs,
    source: SdkSource,
) -> Result<()> {
    let base = device_base_url(host);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(args.timeout)))
        .http_status_as_error(false)
        .build()
        .into();

    let logic = build_logic(target, sign, source)?;
    let needed_mask = mf_linker::cluster_mask(logic.out.cluster_ids.iter().copied())?;
    let status = ota::fetch_status(&agent, &format!("{base}/api/status"));
    if let Some(max) = status.as_ref().map(ota::status_max_seq) {
        if logic.seq <= max {
            bail!(
                "the device already accepted sequence {max}; anti-rollback rejects seq {} (pass --seq > {max})",
                logic.seq
            );
        }
    }
    let plan = ota::plan_push(
        status.as_ref(),
        needed_mask,
        &logic.out.ir().required_sdk_features(),
        args.force_firmware,
    )?;
    println!("plan        {}: {}", plan.kind.as_str(), plan.reason);

    let (payload, kind) = if plan.kind == mf_bundle::PayloadKind::Combo {
        let product_id = ota::envelope_product_id(status.as_ref(), logic.product_id())?;
        let obj = write_manifest_obj(&logic.out)?;
        let fw = link_and_package(&logic, &obj, args.sdk.as_deref(), product_id)?;
        match fw.and_then(|f| f.images) {
            Some(images) => {
                println!("payload     {}", images.combo.display());
                (images.combo_bytes, "MFOT")
            }
            None => bail!(
                "{} but no firmware image could be built: pass --sdk <dir> (or install the \
                 SDK into ~/.matterforge/sdk)",
                plan.reason
            ),
        }
    } else {
        // The plan has checked the features on the device itself
        if let Some(sdk) = resolved_sdk(&logic.out, args.sdk.as_deref())? {
            check_sdk_capacity(&logic.out, &sdk)?;
        }
        (logic.bytes.clone(), "MTLG")
    };

    let url = format!("{base}/api/ota");
    let start = Instant::now();
    let mut resp = agent
        .post(&url)
        .header("Content-Type", "application/octet-stream")
        .send(&payload[..])
        .with_context(|| format!("POST {url}"))?;
    let status = resp.status();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    if !status.is_success() {
        bail!("{url} answered {status}: {}", body.trim());
    }
    println!(
        "pushed      {kind} {} bytes to {url} in {:.0?} ({status}) {}",
        payload.len(),
        start.elapsed(),
        body.trim()
    );
    Ok(())
}

/// The signed payload of an update over Matter: `MFOT`, or `MTLG` if only the logic is wanted. A device does not tell which
/// firmware it runs over Matter, so whether the logic alone will do is up to the user.
fn matter_payload(
    target: &Target,
    sign: &SignArgs,
    sdk: Option<&Path>,
    logic_only: bool,
    source: SdkSource,
) -> Result<Vec<u8>> {
    let logic = build_logic(target, sign, source)?;
    if logic_only {
        if let Some(sdk) = resolved_sdk(&logic.out, sdk)? {
            check_sdk_capacity(&logic.out, &sdk)?;
        }
        if let Some(features) = needed_features(&logic.out) {
            println!("note        the firmware on the device must have {features}, or its lights stop responding");
        }
        return Ok(logic.bytes);
    }
    let obj = write_manifest_obj(&logic.out)?;
    let firmware = link_and_package(&logic, &obj, sdk, logic.product_id())?;
    let images = firmware.and_then(|f| f.images).context(
        "no firmware image could be built: pass --sdk <dir> (or install the SDK into ~/.matterforge/sdk), or send only \
         the logic with --logic-only",
    )?;
    Ok(images.combo_bytes)
}

fn info(path: &Path, pubkey: Option<&str>, key: Option<&Path>) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
    let decoded = decode_bundle(&bytes).with_context(|| format!("decoding {}", path.display()))?;
    let h = &decoded.header;
    let b = &decoded.bundle;
    println!("file          {} ({} bytes)", path.display(), bytes.len());
    println!(
        "magic         MTLG, header_len {MF_LOGIC_HEADER_LEN}, abi_version {:#010x}",
        h.abi_version
    );
    println!("bundle_seq    {}", h.bundle_seq);
    println!(
        "flags         {:#06x} (bridge {})",
        h.flags,
        b.bridge_enabled()
    );
    let compat = check_compat(h, &b.bytecode);
    println!(
        "fingerprint   {} ({})",
        hex::encode(h.stdlib_fingerprint),
        match &compat {
            Err(BundleError::FingerprintMismatch { expected, .. }) =>
                format!("MISMATCH, toolchain expects {expected}"),
            _ => "matches toolchain".into(),
        }
    );
    println!("bc_version    {:#06x}", h.mquickjs_bc_version);
    println!("topology      {}", hex::encode(h.topology_hash));
    println!(
        "config        @{} {} bytes: {} endpoints, {} buses",
        h.config_offset,
        h.config_len,
        b.config.endpoints.len(),
        b.config.buses.len()
    );
    for ep in &b.config.endpoints {
        println!(
            "  endpoint    #{} {} \"{}\" type {:#06x} clusters [{}]",
            ep.local_id,
            ep.slug,
            ep.name,
            ep.device_type_id,
            cluster_names(&ep.cluster_ids).join(", ")
        );
    }
    for bus in &b.config.buses {
        println!("  bus         #{} {}", bus.bus_id, bus.describe());
    }
    println!(
        "routes        @{} {} bytes: {} routes",
        h.routes_offset,
        h.routes_len,
        b.routes.routes.len()
    );
    for r in &b.routes.routes {
        println!(
            "  route       {} source {} -> handler {} (param {})",
            r.source_kind.as_str(),
            r.source_id,
            r.handler_id,
            r.param
        );
    }
    println!(
        "bytecode      @{} {} bytes (magic {:#06x})",
        h.bytecode_offset,
        h.bytecode_len,
        b.bytecode
            .get(..2)
            .map(|m| u16::from_le_bytes([m[0], m[1]]))
            .unwrap_or(0)
    );

    let vk = match (pubkey, key) {
        (Some(hexkey), _) => Some(mf_bundle::parse_verifying_key(hexkey)?),
        (None, Some(k)) => Some(mf_bundle::load_signing_key(k)?.verifying_key()),
        (None, None) => Project::discover_key_near(path).map(|k| k.verifying_key()),
    };
    match vk {
        Some(vk) => match verify_bundle(&bytes, &vk) {
            Ok(()) => println!(
                "signature     VALID (Ed25519, key {})",
                mf_bundle::verifying_key_hex(&vk)
            ),
            Err(e) => {
                println!("signature     INVALID ({e})");
                bail!("signature verification failed");
            }
        },
        None => println!("signature     not verified (pass --pubkey <hex> or --key <file>)"),
    }
    compat.context("bundle is not compatible with this toolchain")?;
    Ok(())
}

fn flash(target: &Target, sign: &SignArgs, args: FlashArgs, source: SdkSource) -> Result<()> {
    let opts = mf_linker::FlashOptions {
        port: args.port,
        baud: args.baud,
        monitor: args.monitor,
        erase_nvs: args.factory_reset && !args.logic_only,
        espflash: None,
    };
    if args.logic_only {
        let LogicArtifacts { out, lbc, .. } = build_logic(target, sign, source)?;
        if let Some(sdk) = resolved_sdk(&out, args.sdk.as_deref())? {
            check_sdk_limits(&out, &sdk)?;
        }
        if let Some(features) = needed_features(&out) {
            println!(
                "note        the device must already run firmware from an SDK with {features}; if it does not, flash \
                 without --logic-only"
            );
        }
        let chip = chip_for_board(&out.ir().board)?;
        let mut manifest: mf_linker::SdkManifest =
            serde_json::from_str("{}").expect("SdkManifest defaults");
        manifest.chip = chip;
        mf_linker::flash_logic(&manifest, &lbc, mf_linker::LOGIC_A_OFFSET, &opts)?;
        println!(
            "flashed     {} -> logic_a @ {:#x}",
            lbc.display(),
            mf_linker::LOGIC_A_OFFSET
        );
        return Ok(());
    }
    let res = build(target, sign, args.sdk.as_deref(), false, source)?;
    let Some(fw) = res.firmware else {
        bail!("flashing firmware needs a prebuilt SDK (--sdk <dir>); use --logic-only to only update logic.lbc");
    };
    let fctry = res.logic.out.out_dir.join("fctry.bin");
    mf_linker::flash_device(&fw.sdk, &fw.elf, Some(&res.logic.lbc), Some(&fctry), &opts)?;
    println!(
        "flashed     {} + {} + {} ({})",
        fw.elf.display(),
        fctry.display(),
        res.logic.lbc.display(),
        res.logic.out.ir().name
    );
    println!(
        "pair it with Home Assistant or Apple Home, code {}",
        res.code.manual_code
    );
    Ok(())
}
