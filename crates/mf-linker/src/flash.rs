//! Serial flashing and monitoring, with the `espflash` library.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use espflash::connection::{Connection, ResetAfterOperation, ResetBeforeOperation};
use espflash::flasher::Flasher;
use espflash::image_format::Segment;
use espflash::target::ProgressCallbacks;
use serialport::{SerialPortType, UsbPortInfo};

use crate::image::{esp_err, parse_chip};
use crate::{elf_to_esp_bin, LinkerError, SdkManifest, FCTRY_OFFSET, LOGIC_A_OFFSET};

/// `nvs` partition (Matter fabrics, Thread dataset, endpoint map): erased by a factory reset.
const NVS_OFFSET: u32 = 0x9000;
const NVS_SIZE: u32 = 0xD000;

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
}

struct Progress {
    total: usize,
    last: usize,
}

impl ProgressCallbacks for Progress {
    fn init(&mut self, addr: u32, total: usize) {
        self.total = total.max(1);
        self.last = usize::MAX;
        eprint!("flash @ {addr:#08x}: ");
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
    Flasher::connect(
        conn,
        true,
        true,
        true,
        Some(parse_chip(&sdk.chip)?),
        opts.baud,
    )
    .map_err(esp_err)
}

/// Flash bootloader + partition table + `firmware.elf`, then the SDK's `ota_data_initial.bin` (so the bootloader picks
/// `ota_0` again), `fctry.bin` and the signed `logic.lbc`, and optionally attach a serial monitor.
pub fn flash_device(
    sdk: &SdkManifest,
    elf: &Path,
    logic: &Path,
    fctry: &Path,
    opts: &FlashOptions,
) -> Result<(), LinkerError> {
    let layout = &sdk.flash;
    let of_sdk = |name: &str| -> Result<(u32, PathBuf), LinkerError> {
        Ok((layout.offset(name)?, sdk.root.join(name)))
    };
    let read = |(addr, path): (u32, PathBuf)| -> Result<Segment<'_>, LinkerError> {
        Ok(Segment {
            addr,
            data: std::fs::read(path)?.into(),
        })
    };
    let mut segments = vec![
        read(of_sdk("bootloader.bin")?)?,
        read(of_sdk("partition-table.bin")?)?,
        Segment {
            addr: layout.offset("firmware.bin")?,
            data: elf_to_esp_bin(&std::fs::read(elf)?, &sdk.chip, &layout.settings)?.into(),
        },
    ];
    if opts.erase_nvs {
        eprintln!("nvs -> {NVS_OFFSET:#08x} (factory reset, {NVS_SIZE} bytes of 0xFF)");
        segments.push(Segment {
            addr: NVS_OFFSET,
            data: vec![0xFF; NVS_SIZE as usize].into(),
        });
    }
    for (label, file) in [
        ("otadata", of_sdk("ota_data_initial.bin")?),
        ("fctry", (FCTRY_OFFSET, fctry.to_path_buf())),
        ("logic.lbc", (LOGIC_A_OFFSET, logic.to_path_buf())),
    ] {
        let mut segment = read(file)?;
        let bytes = segment.data.to_mut();
        bytes.resize(bytes.len().next_multiple_of(4), 0xFF);
        eprintln!("{label} -> {:#08x} ({} bytes)", segment.addr, bytes.len());
        segments.push(segment);
    }
    // One flashing session: a second begin after the app's FLASH_DEFL_END fails on USB-Serial-JTAG
    let mut flasher = connect(sdk, opts)?;
    flasher
        .write_bins_to_flash(&segments, &mut Progress { total: 1, last: 0 })
        .map_err(esp_err)?;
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
