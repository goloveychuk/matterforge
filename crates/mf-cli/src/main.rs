//! `matterforge` — single host binary: TypeScript device DSL → signed `logic.lbc` + custom
//! ESP32 Matter firmware (compiler-free link), flashing and updates over Matter.

mod builds;
mod fabric;
mod ota;
mod project;
mod projects;
mod sdks;
mod serve;
mod versions;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};

use mf_bundle::{
    check_compat, decode_bundle, verify_bundle, BundleError, MF_LOGIC_HEADER_LEN,
    MF_LOGIC_PARTITION_SIZE, MF_STDLIB_FINGERPRINT,
};
use mf_js::{CheckOptions, CheckOutput, SdkSource};
use project::Project;

#[derive(Parser)]
#[command(
    name = "matterforge",
    version,
    about = "TypeScript DSL → Matter 1.6.1 firmware + JS logic for ESP32"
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
    /// `check` + signed logic.lbc and fctry.bin, and with an SDK: firmware.elf / firmware.bin / combo.mfot / update.ota.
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
    /// Run the web IDE on this computer, which then updates and shares devices over Matter.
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

struct FlashArgs {
    sdk: Option<PathBuf>,
    port: Option<String>,
    baud: Option<u32>,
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
        } => {
            let logic = build_logic(&target, &sign, source)?;
            if !no_link {
                link(&logic, sdk.as_deref())?;
            }
            Ok(())
        }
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
            factory_reset,
            monitor,
        } => flash(
            &target,
            &sign,
            FlashArgs {
                sdk,
                port,
                baud,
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

/// Everything up to linking.
struct Logic {
    out: CheckOutput,
    build: mf_build::Build,
    lbc: PathBuf,
    fctry: PathBuf,
    code: mf_matter::SetupCode,
}

fn write(path: PathBuf, data: &[u8]) -> Result<PathBuf> {
    std::fs::write(&path, data).with_context(|| path.display().to_string())?;
    Ok(path)
}

/// `check` + signed `logic.lbc` and `fctry.bin`.
fn build_logic(target: &Target, sign: &SignArgs, source: SdkSource) -> Result<Logic> {
    let out = check(target, source)?;
    let project = Project::new(&out.project_dir);
    let key = project.signing_key(sign.key.as_deref())?;
    let public_key = mf_bundle::verifying_key_hex(&key.verifying_key());
    let sequence = match sign.seq {
        Some(s) => s,
        None => project.next_bundle_seq()?,
    };
    let sequence = u32::try_from(sequence)
        .with_context(|| format!("the sequence {sequence} does not fit into 32 bits"))?;
    let (passcode, discriminator) = project.pairing_credentials()?;
    let request = mf_build::Request {
        ir: out.ir().clone(),
        key,
        sequence,
        product_id: None,
        passcode,
        discriminator,
    };
    let bytecode = &out.bytecode;
    let build = mf_build::Build::new(request, bytecode.bytes.clone(), bytecode.version)?;

    let lbc = write(out.out_dir.join("logic.lbc"), &build.logic)?;
    println!(
        "logic.lbc   {} ({} bytes, {:.1}% of the 64 KiB slot, seq {sequence}, key {}…)",
        lbc.display(),
        build.logic.len(),
        build.logic.len() as f64 * 100.0 / MF_LOGIC_PARTITION_SIZE as f64,
        &public_key[..16]
    );
    let fctry = write(out.out_dir.join("fctry.bin"), &build.fctry)?;
    println!(
        "fctry       {} (verify key, product {:#06x} {:?}, pairing code)",
        fctry.display(),
        build.product_id(),
        out.ir().product_name()
    );
    let code = mf_matter::setup_code(
        mf_build::VENDOR_ID,
        mf_bundle::DEFAULT_MATTER_PRODUCT_ID,
        passcode,
        discriminator,
    )?;
    println!("pairing     {} ({})", code.manual_code, code.qr);
    Ok(Logic {
        out,
        build,
        lbc,
        fctry,
        code,
    })
}

/// Links the firmware and writes `firmware.bin`, `combo.mfot` and `update.ota`. `None` if there is no SDK, and none was
/// asked for.
fn link(logic: &Logic, sdk: Option<&Path>) -> Result<Option<mf_build::Linked>> {
    let ir = logic.out.ir();
    let chip = mf_build::chip_for_board(&ir.board)?;
    let radio = if ir.radio.is_empty() {
        "wifi"
    } else {
        &ir.radio
    };
    let Some(sdk_dir) = mf_linker::resolve_sdk_dir(sdk, &chip, radio) else {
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
    let out_dir = &logic.out.out_dir;
    let linked = mf_build::link(&logic.build, &sdk_dir, None, out_dir)?;
    let report = &linked.firmware.report;
    println!(
        "linked      {} ({} bytes in {:.2?}, clusters: {})",
        linked.elf.display(),
        report.elf_bytes,
        linked.linking,
        report.clusters.join(", ")
    );
    let image = write(out_dir.join("firmware.bin"), &linked.firmware.image)?;
    println!(
        "firmware    {} ({} bytes, {} free in the slot)",
        image.display(),
        report.firmware_bytes,
        report.ota_slot_bytes - report.firmware_bytes
    );
    let update = write(out_dir.join("combo.mfot"), &linked.firmware.update)?;
    let ota = write(out_dir.join("update.ota"), &linked.firmware.matter_ota)?;
    println!(
        "update      {} ({} bytes), for other Matter apps {}",
        update.display(),
        linked.firmware.update.len(),
        ota.display()
    );
    Ok(Some(linked))
}

/// The signed payload of an update over Matter.
fn matter_payload(
    target: &Target,
    sign: &SignArgs,
    sdk: Option<&Path>,
    source: SdkSource,
) -> Result<Vec<u8>> {
    let logic = build_logic(target, sign, source)?;
    let linked = link(&logic, sdk)?.context("an update needs an SDK")?;
    Ok(linked.firmware.update)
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
        erase_nvs: args.factory_reset,
        espflash: None,
    };
    let logic = build_logic(target, sign, source)?;
    let Some(linked) = link(&logic, args.sdk.as_deref())? else {
        bail!("flashing firmware needs a prebuilt SDK (--sdk <dir>)");
    };
    let (lbc, fctry) = (&logic.lbc, &logic.fctry);
    mf_linker::flash_device(&linked.sdk, &linked.elf, Some(lbc), Some(fctry), &opts)?;
    println!(
        "flashed     {} + {} + {} ({})",
        linked.elf.display(),
        fctry.display(),
        lbc.display(),
        logic.out.ir().name
    );
    println!(
        "pair it with Home Assistant or Apple Home, code {}",
        logic.code.manual_code
    );
    Ok(())
}
