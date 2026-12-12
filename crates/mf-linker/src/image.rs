//! Pure-Rust ESP app-image generation (`firmware.elf` → `firmware.bin`), shared by the native CLI
//! and the `wasm32-unknown-unknown` browser build.

use std::path::Path;
use std::str::FromStr;

use espflash::flasher::{FlashData, FlashFrequency, FlashMode, FlashSettings, FlashSize};
use espflash::image_format::idf::IdfBootloaderFormat;
use espflash::target::{Chip, XtalFrequency};

use crate::LinkerError;

pub(crate) fn esp_err(e: espflash::Error) -> LinkerError {
    LinkerError::Flash(e.to_string())
}

/// `"esp32c6"` → [`Chip::Esp32c6`] (case-insensitive).
pub fn parse_chip(chip: &str) -> Result<Chip, LinkerError> {
    Chip::from_str(&chip.to_ascii_lowercase())
        .map_err(|_| LinkerError::Flash(format!("unsupported chip `{chip}`")))
}

fn serde_enum<T: serde::de::DeserializeOwned>(s: String) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s)).ok()
}

/// Flash settings for the image header, from `sdk-manifest.json`-style strings
/// (`"4mb"`, `"dio"`, `"80m"` / `"80MHz"`).
///
/// ESP32-C6 runs its SPI flash from an 80 MHz source with a fixed divider, so ESP-IDF and
/// `esptool.py` encode both `40m` and `80m` as `0x0` in the low nibble of header byte 3 (espflash
/// would emit `0xF`, which the C6 ROM misinterprets). `80m` is mapped to the `40m` encoding there
/// so the header matches IDF byte for byte.
pub fn flash_settings(
    chip: Chip,
    flash_size: &str,
    flash_mode: Option<&str>,
    flash_freq: Option<&str>,
) -> Result<FlashSettings, LinkerError> {
    let size: FlashSize = serde_enum(flash_size.to_ascii_uppercase())
        .ok_or_else(|| LinkerError::Flash(format!("invalid flash size `{flash_size}`")))?;
    let mode = match flash_mode {
        Some(m) => Some(
            serde_enum::<FlashMode>(m.to_ascii_lowercase())
                .ok_or_else(|| LinkerError::Flash(format!("invalid flash mode `{m}`")))?,
        ),
        None => None,
    };
    let freq = match flash_freq {
        Some(f) => {
            let digits: String = f.chars().take_while(|c| c.is_ascii_digit()).collect();
            Some(
                serde_enum::<FlashFrequency>(format!("{digits}MHz"))
                    .ok_or_else(|| LinkerError::Flash(format!("invalid flash frequency `{f}`")))?,
            )
        }
        None => None,
    };
    let freq = match (chip, freq) {
        (Chip::Esp32c6, Some(FlashFrequency::_80Mhz)) => Some(FlashFrequency::_40Mhz),
        (_, f) => f,
    };
    Ok(FlashSettings::new(mode, Some(size), freq))
}

pub(crate) fn app_image<'a>(
    elf: &'a [u8],
    chip: Chip,
    settings: FlashSettings,
    partition_table: Option<&Path>,
    bootloader: Option<&Path>,
    partition_table_offset: Option<u32>,
) -> Result<IdfBootloaderFormat<'a>, LinkerError> {
    let flash_data = FlashData::new(settings, 0, None, chip, XtalFrequency::_40Mhz);
    IdfBootloaderFormat::new(
        elf,
        &flash_data,
        partition_table,
        bootloader,
        partition_table_offset,
        None,
    )
    .map_err(esp_err)
}

/// `firmware.elf` bytes → ESP-IDF app image (`firmware.bin`, what `espflash save-image` writes),
/// using espflash's bundled bootloader header as the template. Pure Rust: also runs in the browser.
pub fn elf_to_esp_bin(
    elf: &[u8],
    chip: &str,
    flash_size: &str,
    flash_mode: Option<&str>,
    flash_freq: Option<&str>,
) -> Result<Vec<u8>, LinkerError> {
    let chip = parse_chip(chip)?;
    let settings = flash_settings(chip, flash_size, flash_mode, flash_freq)?;
    let image = app_image(elf, chip, settings, None, None, None)?;
    Ok(image_bytes(image))
}

pub(crate) fn image_bytes(image: IdfBootloaderFormat<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    for seg in image.ota_segments() {
        out.extend_from_slice(&seg.data);
    }
    out
}
