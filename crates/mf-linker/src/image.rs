//! ESP app images: `firmware.elf` → `firmware.bin`. Runs in the browser too.

use std::str::FromStr;

use espflash::flasher::{FlashData, FlashFrequency, FlashMode, FlashSize};
use espflash::image_format::idf::IdfBootloaderFormat;
use espflash::target::Chip;

use crate::{FlashSettings, LinkerError};

pub(crate) fn esp_err(e: espflash::Error) -> LinkerError {
    LinkerError::Flash(e.to_string())
}

pub(crate) fn parse_chip(chip: &str) -> Result<Chip, LinkerError> {
    Chip::from_str(chip).map_err(|_| LinkerError::Flash(format!("unsupported chip `{chip}`")))
}

/// One of espflash's enums, by the name it has there.
fn setting<T: serde::de::DeserializeOwned>(what: &str, name: String) -> Result<T, LinkerError> {
    serde_json::from_value(serde_json::Value::String(name.clone()))
        .map_err(|_| LinkerError::Flash(format!("invalid flash {what} `{name}`")))
}

/// For the image header.
///
/// ESP32-C6 runs its SPI flash from an 80 MHz source with a fixed divider, so ESP-IDF and
/// `esptool.py` encode both `40m` and `80m` as `0x0` in the low nibble of header byte 3 (espflash
/// would emit `0xF`, which the C6 ROM misinterprets). `80m` is mapped to the `40m` encoding there
/// so the header matches IDF byte for byte.
fn flash_settings(
    chip: Chip,
    flash: &FlashSettings,
) -> Result<espflash::flasher::FlashSettings, LinkerError> {
    let size: FlashSize = setting("size", flash.flash_size.to_ascii_uppercase())?;
    let mode: FlashMode = setting("mode", flash.flash_mode.clone())?;
    let mhz = flash.flash_freq.trim_end_matches('m');
    let freq = match (chip, setting("frequency", format!("{mhz}MHz"))?) {
        (Chip::Esp32c6, FlashFrequency::_80Mhz) => FlashFrequency::_40Mhz,
        (_, freq) => freq,
    };
    Ok(espflash::flasher::FlashSettings::new(
        Some(mode),
        Some(size),
        Some(freq),
    ))
}

/// `firmware.elf` bytes → ESP-IDF app image (`firmware.bin`, what `espflash save-image` writes),
/// using espflash's bundled bootloader header as the template.
pub fn elf_to_esp_bin(
    elf: &[u8],
    chip: &str,
    flash: &FlashSettings,
) -> Result<Vec<u8>, LinkerError> {
    let chip = parse_chip(chip)?;
    let settings = flash_settings(chip, flash)?;
    let flash_data = FlashData::new(settings, 0, None, chip, chip.default_xtal_frequency());
    // Without the SDK's partition table: esp-idf-part 0.6 panics parsing the custom data subtype (0x41) of logic_a/logic_b
    let image =
        IdfBootloaderFormat::new(elf, &flash_data, None, None, None, None).map_err(esp_err)?;
    let mut out = Vec::new();
    for seg in image.ota_segments() {
        out.extend_from_slice(&seg.data);
    }
    Ok(out)
}
