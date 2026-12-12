//! Serial flashing, monitoring and SDK-aware `firmware.bin` generation (`native` feature).
//!
//! Uses the embedded `espflash` 4.x **library** (no external tools needed). An external `espflash`
//! CLI can still be forced with [`FlashOptions::espflash`] / `$MATTERFORGE_ESPFLASH`, which is also
//! how the tests exercise the command lines without hardware.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use espflash::connection::{Connection, ResetAfterOperation, ResetBeforeOperation};
use espflash::flasher::Flasher;
use espflash::image_format::idf::IdfBootloaderFormat;
use espflash::image_format::Segment;
use espflash::target::{Chip, ProgressCallbacks};
use serialport::{SerialPortType, UsbPortInfo};

use crate::image::{self, esp_err, flash_settings, image_bytes, parse_chip};
use crate::{
    run_interactive, run_tool, LinkerError, SdkManifest, FCTRY_OFFSET, LOGIC_A_OFFSET, NVS_OFFSET,
    NVS_SIZE,
};

/// USB vendor IDs of common ESP32 serial bridges (Espressif USB-Serial-JTAG, CP210x, CH34x, FTDI).
const ESP_USB_VIDS: [u16; 4] = [0x303A, 0x10C4, 0x1A86, 0x0403];

#[derive(Debug, Clone, Default)]
pub struct FlashOptions {
    pub port: Option<String>,
    pub baud: Option<u32>,
    pub monitor: bool,
    /// Factory reset: blank the `nvs` partition, so the device forgets its Matter fabrics and Thread
    /// network (with a fabric present it never re-opens BLE commissioning).
    pub erase_nvs: bool,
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

fn chip(sdk: &SdkManifest) -> Result<Chip, LinkerError> {
    parse_chip(&sdk.chip)
}

fn app_image<'a>(sdk: &SdkManifest, elf: &'a [u8]) -> Result<IdfBootloaderFormat<'a>, LinkerError> {
    let chip = chip(sdk)?;
    let settings = flash_settings(
        chip,
        &sdk.flash.flash_size,
        sdk.flash.flash_mode.as_deref(),
        sdk.flash.flash_freq.as_deref(),
    )?;
    // The SDK's partition table is never handed to espflash: esp-idf-part 0.6 panics parsing the
    // custom data subtype (0x41) of logic_a/logic_b. flash_device writes the SDK files verbatim.
    image::app_image(elf, chip, settings, None, None, None)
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
    std::fs::write(bin, image_bytes(image))?;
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

/// Data partitions written next to the app: the SDK's `ota_data_initial.bin` (so the bootloader
/// picks `ota_0` again), `fctry.bin` and the signed `logic.lbc` in `logic_a`.
fn extra_images(
    sdk: &SdkManifest,
    logic: Option<&Path>,
    fctry: Option<&Path>,
) -> Vec<(u32, String, PathBuf)> {
    let mut out = Vec::new();
    if let (Some(off), Some(p)) = (sdk.flash.ota_data_offset, sdk.file(&sdk.flash.ota_data)) {
        out.push((off, "otadata".to_string(), p));
    }
    if let Some(p) = fctry {
        out.push((FCTRY_OFFSET, "fctry".to_string(), p.to_path_buf()));
    }
    if let Some(p) = logic {
        out.push((LOGIC_A_OFFSET, "logic.lbc".to_string(), p.to_path_buf()));
    }
    out
}

/// Flash bootloader + partition table + `firmware.elf` + otadata, then optionally `fctry.bin` and
/// the signed `logic.lbc` into `logic_a`, and optionally attach a serial monitor.
pub fn flash_device(
    sdk: &SdkManifest,
    elf: &Path,
    logic: Option<&Path>,
    fctry: Option<&Path>,
    opts: &FlashOptions,
) -> Result<(), LinkerError> {
    let extras = extra_images(sdk, logic, fctry);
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
        if opts.erase_nvs {
            let mut cmd = Command::new(&cli);
            cmd.arg("erase-region");
            cli_connect_args(&mut cmd, sdk, opts);
            cmd.arg(format!("{NVS_OFFSET:#x}"))
                .arg(format!("{NVS_SIZE:#x}"));
            run_interactive(&mut cmd)?;
        }
        for (offset, _, path) in &extras {
            flash_logic(
                sdk,
                path,
                *offset,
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
    let bl = sdk.file(&sdk.flash.bootloader);
    let pt = sdk.file(&sdk.flash.partition_table);
    let mut segments: Vec<Segment<'_>> = match (bl, pt) {
        (Some(bl), Some(pt)) => vec![
            Segment {
                addr: sdk.flash.bootloader_offset,
                data: std::fs::read(bl)?.into(),
            },
            Segment {
                addr: sdk.flash.partition_table_offset,
                data: std::fs::read(pt)?.into(),
            },
            Segment {
                addr: sdk.flash.app_offset,
                data: image_bytes(image).into(),
            },
        ],
        // Minimal SDK without its own images: espflash's bootloader + single-app table
        _ => image.flash_segments().collect(),
    };
    if opts.erase_nvs {
        eprintln!("nvs -> {NVS_OFFSET:#08x} (factory reset, {NVS_SIZE} bytes of 0xFF)");
        segments.push(Segment {
            addr: NVS_OFFSET,
            data: vec![0xFF; NVS_SIZE as usize].into(),
        });
    }
    for (offset, label, path) in &extras {
        let mut bytes = std::fs::read(path)?;
        bytes.resize(bytes.len().next_multiple_of(4), 0xFF);
        eprintln!("{label} -> {offset:#08x} ({} bytes)", bytes.len());
        segments.push(Segment {
            addr: *offset,
            data: bytes.into(),
        });
    }
    // One flashing session: a second begin after the app's FLASH_DEFL_END fails on USB-Serial-JTAG
    let mut flasher = connect(sdk, opts)?;
    flasher
        .write_bins_to_flash(
            &segments,
            &mut Progress {
                label: "flash".into(),
                total: 1,
                last: 0,
            },
        )
        .map_err(esp_err)?;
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
