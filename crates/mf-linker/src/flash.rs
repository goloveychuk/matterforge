//! Flashing and ESP app-image generation.
//!
//! Uses the embedded `espflash` 4.x **library** (no external tools needed). An external `espflash`
//! CLI can still be forced with [`FlashOptions::espflash`] / `$MATTERFORGE_ESPFLASH`, which is also
//! how the tests exercise the command lines without hardware.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;
use std::time::Duration;

use espflash::connection::{Connection, ResetAfterOperation, ResetBeforeOperation};
use espflash::flasher::{FlashData, FlashFrequency, FlashMode, FlashSettings, FlashSize, Flasher};
use espflash::image_format::idf::IdfBootloaderFormat;
use espflash::target::{Chip, ProgressCallbacks, XtalFrequency};
use serialport::{SerialPortType, UsbPortInfo};

use crate::{run_interactive, run_tool, LinkerError, SdkManifest};

/// `logic_a` partition offset (`DESIGN.md §3`).
pub const LOGIC_A_OFFSET: u32 = 0x3E_0000;
/// `logic_b` partition offset (`DESIGN.md §3`).
pub const LOGIC_B_OFFSET: u32 = 0x3F_0000;

/// USB vendor IDs of common ESP32 serial bridges (Espressif USB-Serial-JTAG, CP210x, CH34x, FTDI).
const ESP_USB_VIDS: [u16; 4] = [0x303A, 0x10C4, 0x1A86, 0x0403];

#[derive(Debug, Clone, Default)]
pub struct FlashOptions {
    pub port: Option<String>,
    pub baud: Option<u32>,
    pub monitor: bool,
    /// Use this external `espflash` executable instead of the embedded library
    /// (also settable via `$MATTERFORGE_ESPFLASH`).
    pub espflash: Option<PathBuf>,
}

/// External `espflash` CLI override, if any.
pub fn espflash_path(explicit: Option<&Path>) -> Option<PathBuf> {
    explicit
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("MATTERFORGE_ESPFLASH").map(PathBuf::from))
}

fn esp_err(e: espflash::Error) -> LinkerError {
    LinkerError::Flash(e.to_string())
}

fn chip(sdk: &SdkManifest) -> Result<Chip, LinkerError> {
    Chip::from_str(&sdk.chip.to_ascii_lowercase())
        .map_err(|_| LinkerError::Flash(format!("unsupported chip `{}`", sdk.chip)))
}

fn serde_enum<T: serde::de::DeserializeOwned>(s: String) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s)).ok()
}

fn flash_settings(sdk: &SdkManifest) -> Result<FlashSettings, LinkerError> {
    let size: FlashSize =
        serde_enum(sdk.flash.flash_size.to_ascii_uppercase()).ok_or_else(|| {
            LinkerError::Flash(format!("invalid flash size `{}`", sdk.flash.flash_size))
        })?;
    let mode = match &sdk.flash.flash_mode {
        Some(m) => Some(
            serde_enum::<FlashMode>(m.to_ascii_lowercase())
                .ok_or_else(|| LinkerError::Flash(format!("invalid flash mode `{m}`")))?,
        ),
        None => None,
    };
    let freq = match &sdk.flash.flash_freq {
        Some(f) => {
            let digits: String = f.chars().take_while(|c| c.is_ascii_digit()).collect();
            Some(
                serde_enum::<FlashFrequency>(format!("{digits}MHz"))
                    .ok_or_else(|| LinkerError::Flash(format!("invalid flash frequency `{f}`")))?,
            )
        }
        None => None,
    };
    Ok(FlashSettings::new(mode, Some(size), freq))
}

fn app_image<'a>(sdk: &SdkManifest, elf: &'a [u8]) -> Result<IdfBootloaderFormat<'a>, LinkerError> {
    let flash_data = FlashData::new(
        flash_settings(sdk)?,
        0,
        None,
        chip(sdk)?,
        XtalFrequency::_40Mhz,
    );
    let pt = sdk.file(&sdk.flash.partition_table);
    let bl = sdk.file(&sdk.flash.bootloader);
    IdfBootloaderFormat::new(
        elf,
        &flash_data,
        pt.as_deref(),
        bl.as_deref(),
        Some(sdk.flash.partition_table_offset),
        None,
    )
    .map_err(esp_err)
}

/// `firmware.elf` → ESP app image `firmware.bin` (what `espflash save-image` produces).
pub fn elf_to_bin(
    sdk: &SdkManifest,
    elf: &Path,
    bin: &Path,
    espflash: Option<&Path>,
) -> Result<(), LinkerError> {
    if let Some(cli) = espflash_path(espflash) {
        let mut cmd = Command::new(cli);
        cmd.arg("save-image")
            .arg("--chip")
            .arg(&sdk.chip)
            .arg("--flash-size")
            .arg(&sdk.flash.flash_size);
        if let Some(m) = &sdk.flash.flash_mode {
            cmd.arg("--flash-mode").arg(m);
        }
        if let Some(f) = &sdk.flash.flash_freq {
            cmd.arg("--flash-freq").arg(f);
        }
        cmd.arg(elf).arg(bin);
        run_tool(&mut cmd)?;
        if !bin.is_file() {
            return Err(LinkerError::Sdk(format!(
                "espflash did not produce {}",
                bin.display()
            )));
        }
        return Ok(());
    }
    let data = std::fs::read(elf)?;
    let image = app_image(sdk, &data)?;
    let mut out = Vec::new();
    for seg in image.ota_segments() {
        out.extend_from_slice(&seg.data);
    }
    std::fs::write(bin, out)?;
    Ok(())
}

struct Progress {
    label: String,
    total: usize,
    last: usize,
}

impl ProgressCallbacks for Progress {
    fn init(&mut self, addr: u32, total: usize) {
        self.total = total.max(1);
        self.last = usize::MAX;
        eprint!("{} @ {addr:#08x}: ", self.label);
    }
    fn update(&mut self, current: usize) {
        let pct = current * 100 / self.total;
        if pct / 10 != self.last / 10 || self.last == usize::MAX {
            eprint!("{pct}% ");
            self.last = pct;
        }
    }
    fn verifying(&mut self) {
        eprint!("verifying… ");
    }
    fn finish(&mut self, skipped: bool) {
        eprintln!(
            "{}",
            if skipped {
                "unchanged, skipped"
            } else {
                "done"
            }
        );
    }
}

/// Pick the serial port: explicit `--port`, else the single USB port with a known ESP bridge VID.
fn select_port(explicit: Option<&str>) -> Result<(String, UsbPortInfo), LinkerError> {
    let ports = serialport::available_ports()
        .map_err(|e| LinkerError::Flash(format!("listing serial ports: {e}")))?;
    let usb = |p: &serialport::SerialPortInfo| match &p.port_type {
        SerialPortType::UsbPort(info) => Some(info.clone()),
        _ => None,
    };
    let unknown = UsbPortInfo {
        vid: 0,
        pid: 0,
        serial_number: None,
        manufacturer: None,
        product: None,
    };
    if let Some(name) = explicit {
        let info = ports
            .iter()
            .find(|p| p.port_name == name)
            .and_then(usb)
            .unwrap_or(unknown);
        return Ok((name.to_string(), info));
    }
    let candidates: Vec<(String, UsbPortInfo)> = ports
        .iter()
        .filter_map(|p| {
            usb(p)
                .filter(|i| ESP_USB_VIDS.contains(&i.vid))
                .map(|i| (p.port_name.clone(), i))
        })
        .filter(|(name, _)| !name.starts_with("/dev/tty.") || !cfg!(target_os = "macos"))
        .collect();
    match candidates.len() {
        1 => Ok(candidates.into_iter().next().unwrap()),
        0 => Err(LinkerError::Flash(
            "no ESP32 serial port found; connect the board or pass --port".into(),
        )),
        _ => Err(LinkerError::Flash(format!(
            "several serial ports found ({}); pass --port",
            candidates
                .iter()
                .map(|c| c.0.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

fn connect(sdk: &SdkManifest, opts: &FlashOptions) -> Result<Flasher, LinkerError> {
    let (name, info) = select_port(opts.port.as_deref())?;
    let port = serialport::new(&name, 115_200)
        .timeout(Duration::from_secs(3))
        .open_native()
        .map_err(|e| LinkerError::Flash(format!("opening {name}: {e}")))?;
    let conn = Connection::new(
        port,
        info,
        ResetAfterOperation::HardReset,
        ResetBeforeOperation::DefaultReset,
        115_200,
    );
    eprintln!("connecting to {} on {name}…", sdk.chip);
    Flasher::connect(conn, true, true, true, Some(chip(sdk)?), opts.baud).map_err(esp_err)
}

fn cli_connect_args(cmd: &mut Command, sdk: &SdkManifest, opts: &FlashOptions) {
    cmd.arg("--chip").arg(&sdk.chip);
    if let Some(port) = &opts.port {
        cmd.arg("--port").arg(port);
    }
    if let Some(baud) = opts.baud {
        cmd.arg("--baud").arg(baud.to_string());
    }
}

/// Flash bootloader + partition table + `firmware.elf`, then optionally the signed `logic.lbc`
/// into `logic_a`, and optionally attach a serial monitor.
pub fn flash_device(
    sdk: &SdkManifest,
    elf: &Path,
    logic: Option<&Path>,
    opts: &FlashOptions,
) -> Result<(), LinkerError> {
    if let Some(cli) = espflash_path(opts.espflash.as_deref()) {
        let mut cmd = Command::new(&cli);
        cmd.arg("flash");
        cli_connect_args(&mut cmd, sdk, opts);
        cmd.arg("--flash-size").arg(&sdk.flash.flash_size);
        if let Some(bl) = sdk.file(&sdk.flash.bootloader) {
            cmd.arg("--bootloader").arg(bl);
        }
        if let Some(pt) = sdk.file(&sdk.flash.partition_table) {
            cmd.arg("--partition-table").arg(pt);
        }
        cmd.arg(elf);
        run_interactive(&mut cmd)?;
        if let Some(logic) = logic {
            flash_logic(
                sdk,
                logic,
                LOGIC_A_OFFSET,
                &FlashOptions {
                    monitor: false,
                    ..opts.clone()
                },
            )?;
        }
        if opts.monitor {
            monitor(sdk, opts)?;
        }
        return Ok(());
    }

    let data = std::fs::read(elf)?;
    let image = app_image(sdk, &data)?;
    let mut flasher = connect(sdk, opts)?;
    flasher
        .load_image_to_flash(
            &mut Progress {
                label: "firmware".into(),
                total: 1,
                last: 0,
            },
            image.into(),
        )
        .map_err(esp_err)?;
    if let Some(logic) = logic {
        let bytes = std::fs::read(logic)?;
        flasher
            .write_bin_to_flash(
                LOGIC_A_OFFSET,
                &bytes,
                &mut Progress {
                    label: "logic.lbc".into(),
                    total: 1,
                    last: 0,
                },
            )
            .map_err(esp_err)?;
    }
    finish(flasher, opts)
}

/// Write a signed `logic.lbc` straight into a logic partition.
pub fn flash_logic(
    sdk: &SdkManifest,
    logic: &Path,
    offset: u32,
    opts: &FlashOptions,
) -> Result<(), LinkerError> {
    if let Some(cli) = espflash_path(opts.espflash.as_deref()) {
        let mut cmd = Command::new(cli);
        cmd.arg("write-bin");
        cli_connect_args(&mut cmd, sdk, opts);
        cmd.arg(format!("{offset:#x}")).arg(logic);
        run_interactive(&mut cmd)?;
        if opts.monitor {
            monitor(sdk, opts)?;
        }
        return Ok(());
    }
    let bytes = std::fs::read(logic)?;
    let mut flasher = connect(sdk, opts)?;
    flasher
        .write_bin_to_flash(
            offset,
            &bytes,
            &mut Progress {
                label: "logic.lbc".into(),
                total: 1,
                last: 0,
            },
        )
        .map_err(esp_err)?;
    finish(flasher, opts)
}

fn finish(flasher: Flasher, opts: &FlashOptions) -> Result<(), LinkerError> {
    let mut conn = flasher.into_connection();
    conn.reset().map_err(esp_err)?;
    if opts.monitor {
        pump_serial(conn.into_serial())?;
    }
    Ok(())
}

/// Copy device serial output to stdout until the process is interrupted.
fn pump_serial<P: Read>(mut port: P) -> Result<(), LinkerError> {
    eprintln!("--- serial monitor (Ctrl-C to exit) ---");
    let mut buf = [0u8; 1024];
    let mut stdout = std::io::stdout();
    loop {
        match port.read(&mut buf) {
            Ok(0) => continue,
            Ok(n) => {
                stdout.write_all(&buf[..n])?;
                stdout.flush()?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

/// Attach a serial monitor (embedded, or `espflash monitor` with an external CLI).
pub fn monitor(sdk: &SdkManifest, opts: &FlashOptions) -> Result<(), LinkerError> {
    if let Some(cli) = espflash_path(opts.espflash.as_deref()) {
        let mut cmd = Command::new(cli);
        cmd.arg("monitor");
        if let Some(port) = &opts.port {
            cmd.arg("--port").arg(port);
        }
        return run_interactive(&mut cmd);
    }
    let (name, _) = select_port(opts.port.as_deref())?;
    let _ = sdk;
    let port = serialport::new(&name, 115_200)
        .timeout(Duration::from_millis(200))
        .open()
        .map_err(|e| LinkerError::Flash(format!("opening {name}: {e}")))?;
    pump_serial(port)
}
