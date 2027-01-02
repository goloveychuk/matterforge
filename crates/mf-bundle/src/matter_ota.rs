//! CSA Matter OTA image files (Matter Core spec §11.21.2, `src/app/ota_image_tool.py`).
//!
//! ```text
//! u32 FileIdentifier = 0x1BEEF11E | u64 TotalSize | u32 HeaderSize | TLV header | payload
//! ```
//!
//! Integers in the header use the minimal TLV width, like those of `ota_image_tool.py create`.

use sha2::{Digest, Sha256};

const MAGIC: u32 = 0x1BEE_F11E;
/// `FileIdentifier` + `TotalSize` + `HeaderSize`.
const PREFIX_LEN: usize = 16;
/// IANA Named Information hash algorithm `sha-256`.
const DIGEST_TYPE_SHA256: u32 = 1;
/// CSA test vendor ID (`0xFFF1`), used until a real VID is assigned.
pub const TEST_VENDOR_ID: u16 = 0xFFF1;

const TAG_VENDOR_ID: u8 = 0;
const TAG_PRODUCT_ID: u8 = 1;
const TAG_SW_VERSION: u8 = 2;
const TAG_SW_VERSION_STR: u8 = 3;
const TAG_PAYLOAD_SIZE: u8 = 4;
const TAG_MIN_VERSION: u8 = 5;
const TAG_MAX_VERSION: u8 = 6;
const TAG_DIGEST_TYPE: u8 = 8;
const TAG_DIGEST: u8 = 9;

const TLV_CONTEXT_TAG: u8 = 0x20;
const TLV_UINT8: u8 = 0x04;
const TLV_UTF8_1: u8 = 0x0C;
const TLV_BYTES_1: u8 = 0x10;
const TLV_STRUCT: u8 = 0x15;
const TLV_END: u8 = 0x18;

fn put_uint(out: &mut Vec<u8>, tag: u8, v: u32) {
    let (width_code, len) = match v {
        0..=0xFF => (0, 1),
        0x100..=0xFFFF => (1, 2),
        _ => (2, 4),
    };
    out.extend([TLV_CONTEXT_TAG | (TLV_UINT8 + width_code), tag]);
    out.extend(&v.to_le_bytes()[..len]);
}

/// At most 255 bytes.
fn put_octets(out: &mut Vec<u8>, ty: u8, tag: u8, data: &[u8]) {
    out.extend([TLV_CONTEXT_TAG | ty, tag, data.len() as u8]);
    out.extend(data);
}

/// Wrap `payload` (a signed `MFOT`, or an `MFD1`) into a Matter `.ota` image. The version string is the version in decimal,
/// as the firmware tells it (MfConfigurationManager in `firmware/core`). With `only_from`, providers offer it only to devices
/// that run that version.
pub fn pack_matter_ota(
    payload: &[u8],
    vendor_id: u16,
    product_id: u16,
    version: u32,
    only_from: Option<u32>,
) -> Vec<u8> {
    let mut tlv = vec![TLV_STRUCT];
    put_uint(&mut tlv, TAG_VENDOR_ID, vendor_id.into());
    put_uint(&mut tlv, TAG_PRODUCT_ID, product_id.into());
    put_uint(&mut tlv, TAG_SW_VERSION, version);
    let version = version.to_string();
    put_octets(&mut tlv, TLV_UTF8_1, TAG_SW_VERSION_STR, version.as_bytes());
    put_uint(&mut tlv, TAG_PAYLOAD_SIZE, payload.len() as u32);
    if let Some(running) = only_from {
        put_uint(&mut tlv, TAG_MIN_VERSION, running);
        put_uint(&mut tlv, TAG_MAX_VERSION, running);
    }
    put_uint(&mut tlv, TAG_DIGEST_TYPE, DIGEST_TYPE_SHA256);
    put_octets(&mut tlv, TLV_BYTES_1, TAG_DIGEST, &Sha256::digest(payload));
    tlv.push(TLV_END);

    let total = PREFIX_LEN + tlv.len() + payload.len();
    let mut out = Vec::with_capacity(total);
    out.extend(MAGIC.to_le_bytes());
    out.extend((total as u64).to_le_bytes());
    out.extend((tlv.len() as u32).to_le_bytes());
    out.extend(tlv);
    out.extend(payload);
    out
}

/// What [`pack_matter_ota`] wrapped.
pub fn matter_ota_payload(image: &[u8]) -> Option<&[u8]> {
    let header_len = image.get(PREFIX_LEN - 4..PREFIX_LEN)?;
    let header_len = u32::from_le_bytes(header_len.try_into().ok()?) as usize;
    image.get(PREFIX_LEN + header_len..)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As `ota_image_tool.py create -v 0xFFF1 -p 0x8001 -vn 2 -vs 2 -da sha256` packs `MTLGabcdefgh`.
    const GOLDEN: &str = "1ef1ee1b56000000000000003a000000152500f1ff250101802402022c03013224040c24080130092016b07de225ad181e8d41e0d738a41cb3607a09f6b039f5cfe5a7e9b650d32d8c184d544c476162636465666768";

    #[test]
    fn reproduces_ota_image_tool_golden_vector() {
        let image = pack_matter_ota(b"MTLGabcdefgh", 0xFFF1, 0x8001, 2, None);
        assert_eq!(hex::encode(&image), GOLDEN);
        assert_eq!(matter_ota_payload(&image).unwrap(), b"MTLGabcdefgh");
    }

    #[test]
    fn integers_have_the_minimal_width() {
        let image = pack_matter_ota(&[0; 70_000], 1, 0xFFFE, 0x1234_5678, Some(0x1234));
        assert_eq!(image[16..20], [TLV_STRUCT, 0x24, 0, 1]);
        assert_eq!(image[20..24], [0x25, 1, 0xFE, 0xFF]);
        assert_eq!(image[24..30], [0x26, 2, 0x78, 0x56, 0x34, 0x12]);
        assert_eq!(&image[30..42], b"\x2C\x03\x09305419896");
        assert_eq!(image[42..48], [0x26, 4, 0x70, 0x11, 1, 0]);
        assert_eq!(image[48..56], [0x25, 5, 0x34, 0x12, 0x25, 6, 0x34, 0x12]);
    }
}
