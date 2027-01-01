//! `matterforge fabric`: devices that are in Home Assistant or Apple Home join our own Matter fabric too, and then take
//! updates over it, also on Thread.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use clap::{Args, Subcommand};
use mf_js::SdkSource;
use mf_matter::{Fabric, Node, PushState};

use crate::{SignArgs, Target};

#[derive(Args)]
pub struct FabricArgs {
    /// Where the keys of the fabric are kept (default: $MATTERFORGE_HOME/fabric or ~/.matterforge/fabric). Whoever has
    /// them controls the devices, and without them every device has to be paired again.
    #[arg(long, global = true)]
    fabric_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: FabricCommand,
}

#[derive(Subcommand)]
enum FabricCommand {
    /// Add a device that is in Home Assistant or Apple Home already, with the code its "Share device" shows.
    Pair {
        /// 11 digits, or the text of the QR code (MT:...).
        code: String,
        /// What to call the device here (default: its product name).
        #[arg(long)]
        name: Option<String>,
    },
    /// List the devices, what they run and which apps they are paired with.
    List,
    /// Build device.ts and send firmware + logic to a device over Matter: as the difference to the firmware it got from
    /// here last, else completely, which takes minutes over Thread.
    Push {
        /// Number or name, as in `fabric list`.
        node: String,
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        sign: SignArgs,
        /// Prebuilt chip×radio SDK for the firmware.
        #[arg(long)]
        sdk: Option<PathBuf>,
        /// Send this signed combo.mfot or firmware.mffw instead of building one.
        #[arg(long, conflicts_with_all = ["sdk", "key", "seq", "out"])]
        file: Option<PathBuf>,
    },
    /// Let another app pair with a device: shows the code for it.
    OpenPairing {
        /// Number or name, as in `fabric list`.
        node: String,
        /// How long the code works.
        #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u8).range(3..=15))]
        minutes: u8,
    },
    /// Make the code of an open pairing window useless.
    ClosePairing {
        /// Number or name, as in `fabric list`.
        node: String,
    },
    /// Take a device off this fabric. It stays in its other apps.
    Remove {
        /// Number or name, as in `fabric list`.
        node: String,
        /// Only remove it here, for a device that no longer exists.
        #[arg(long)]
        forget: bool,
    },
}

pub fn run(args: FabricArgs, source: SdkSource) -> Result<()> {
    // To see what happens on the network: RUST_LOG=mf_matter=info,rs_matter=warn
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("off")).init();
    let dir = match args.fabric_dir {
        Some(dir) => dir,
        None => default_dir()?,
    };
    if !matches!(args.command, FabricCommand::Pair { .. }) && !Fabric::exists(&dir) {
        bail!(
            "there is no fabric in {} yet: `matterforge fabric pair <code>` creates it with the first device",
            dir.display()
        );
    }
    let fabric = Fabric::open(&dir)?;
    match args.command {
        FabricCommand::Pair { code, name } => {
            println!("looking for the device...");
            let node = fabric.pair(&code, name.as_deref())?;
            println!("paired      {} \"{}\"", node.id, node.name);
        }
        FabricCommand::List => list(&fabric),
        FabricCommand::Push {
            node,
            target,
            sign,
            sdk,
            file,
        } => {
            let node = find(&fabric, &node)?;
            // Before a build that would be for nothing
            let status = fabric.status(node.id)?;
            println!(
                "device      {} \"{}\" runs version {}",
                node.id, node.name, status.version
            );
            let payload = match file {
                Some(file) => {
                    std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?
                }
                None => crate::matter_payload(&target, &sign, sdk.as_deref(), source)?,
            };
            push(&fabric, &node, payload)?;
        }
        FabricCommand::OpenPairing { node, minutes } => {
            let node = find(&fabric, &node)?;
            let window = fabric.open_pairing(node.id, minutes)?;
            println!("{}", mf_matter::render_qr(&window.qr)?);
            println!("code        {}", window.manual_code);
            println!("QR text     {}", window.qr);
            let left = window.expires_at.duration_since(SystemTime::now());
            println!(
                "Add \"{}\" in the other app, on this network, within {} minutes.",
                node.name,
                left.unwrap_or_default().as_secs().div_ceil(60)
            );
        }
        FabricCommand::ClosePairing { node } => {
            let node = find(&fabric, &node)?;
            fabric.close_pairing(node.id)?;
            println!("closed      pairing of \"{}\"", node.name);
        }
        FabricCommand::Remove { node, forget } => {
            let node = find(&fabric, &node)?;
            if forget {
                fabric.forget(node.id)?;
            } else {
                fabric
                    .remove(node.id)
                    .context("not removed (use --forget if the device no longer exists)")?;
            }
            println!("removed     {} \"{}\"", node.id, node.name);
        }
    }
    Ok(())
}

pub fn default_dir() -> Result<PathBuf> {
    Ok(home()?.join("fabric"))
}

/// `$MATTERFORGE_HOME`, or `~/.matterforge`.
pub fn home() -> Result<PathBuf> {
    if let Some(home) = std::env::var_os("MATTERFORGE_HOME") {
        return Ok(PathBuf::from(home));
    }
    let home = std::env::var_os("HOME").context("neither MATTERFORGE_HOME nor HOME is set")?;
    Ok(PathBuf::from(home).join(".matterforge"))
}

fn find(fabric: &Fabric, wanted: &str) -> Result<Node> {
    let nodes = fabric.nodes();
    if let Some(node) = nodes.iter().find(|n| n.id.to_string() == wanted) {
        return Ok(node.clone());
    }
    let mut named = nodes
        .iter()
        .filter(|n| n.name.to_lowercase() == wanted.to_lowercase());
    match (named.next(), named.next()) {
        (Some(node), None) => Ok(node.clone()),
        (Some(_), Some(_)) => bail!(
            "more than one device is called \"{wanted}\": use the number from `matterforge fabric list`"
        ),
        (None, _) => bail!("no device \"{wanted}\" on this fabric, see `matterforge fabric list`"),
    }
}

fn list(fabric: &Fabric) {
    let nodes = fabric.nodes();
    if nodes.is_empty() {
        println!("no devices: add one with `matterforge fabric pair <code>`");
    }
    // Each can take a while to answer, or not to
    let lines: Vec<String> = std::thread::scope(|scope| {
        let asked: Vec<_> = nodes
            .iter()
            .map(|node| scope.spawn(|| describe(fabric, node)))
            .collect();
        asked
            .into_iter()
            .map(|line| line.join().expect("describe does not panic"))
            .collect()
    });
    for line in lines {
        println!("{line}");
    }
}

fn describe(fabric: &Fabric, node: &Node) -> String {
    if !node.joined {
        return format!(
            "{:<4} {:<28} flashed, joins once it is paired with another app",
            node.id, node.name
        );
    }
    let about = || -> Result<String> {
        let status = fabric.status(node.id)?;
        let apps: Vec<String> = fabric
            .paired_with(node.id)?
            .iter()
            .filter(|app| !app.ours)
            .map(|app| match app.vendor() {
                Some(vendor) => vendor.into(),
                None if !app.label.is_empty() => app.label.clone(),
                None => format!("vendor {:#06x}", app.vendor_id),
            })
            .collect();
        Ok(format!(
            "version {}{}, also in: {}",
            status.version,
            if status.updating { " (updating)" } else { "" },
            if apps.is_empty() {
                "no other app".into()
            } else {
                apps.join(", ")
            }
        ))
    };
    let about = about().unwrap_or_else(|e| format!("not reachable: {}", e.root_cause()));
    format!("{:<4} {:<28} {about}", node.id, node.name)
}

fn push(fabric: &Fabric, node: &Node, payload: Vec<u8>) -> Result<()> {
    let id = fabric.push(node.id, payload)?;
    let (mut size, mut shown) = (None, None);
    loop {
        let state = fabric.push_state(id)?;
        let now = fabric.push_size(id)?;
        if size != Some(now) {
            let (sent, whole) = now;
            match size.replace(now) {
                None if sent < whole => println!("announced   {sent} bytes instead of {whole}"),
                None => println!("announced   {sent} bytes"),
                Some(_) => {
                    println!("note        the device refused the delta, sending all {sent} bytes")
                }
            }
        }
        let line = match &state {
            PushState::WaitingForDevice => None,
            PushState::Downloading { percent } => {
                Some(format!("downloading {}%", percent / 10 * 10))
            }
            PushState::Installing => Some("installing  the device checks it and restarts".into()),
            PushState::Checking => Some("checking    whether it keeps running".into()),
            PushState::Done => Some(format!("updated     \"{}\"", node.name)),
            PushState::RolledBack { running } => bail!(
                "the device runs version {running}: it refused the update, or went back because the new version failed"
            ),
            PushState::Failed(why) => bail!("{why}"),
        };
        if line.is_some() && line != shown {
            println!("{}", line.as_deref().unwrap_or_default());
            shown = line;
        }
        if state.is_final() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
