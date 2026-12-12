//! CSA Matter OTA image files (Matter Core spec §11.21.2, `src/app/ota_image_tool.py`).
//!
//! ```text
//! u32 FileIdentifier = 0x1BEEF11E | u64 TotalSize | u32 HeaderSize | TLV header | payload
//! ```
//!
//! The header is an anonymous TLV structure with context tags `0 VendorID`, `1 ProductID`,
//! `2 SoftwareVersion`, `3 SoftwareVersionString`, `4 PayloadSize`, optional
//! `5 MinApplicableSoftwareVersion`, `6 MaxApplicableSoftwareVersion`, `7 ReleaseNotesURL`,
//! `8 ImageDigestType` and `9 ImageDigest`. Integers use the minimal TLV width, exactly like
//! `ota_image_tool.py create`, so images are byte-identical to the reference tool.

use sha2::{Digest, Sha256};

use crate::{BundleError, Result};

pub const MATTER_OTA_MAGIC: u32 = 0x1BEE_F11E;
/// `FileIdentifier` + `TotalSize` + `HeaderSize`.
pub const MATTER_OTA_PREFIX_LEN: usize = 16;
/// IANA Named Information hash algorithm `sha-256`.
pub const DIGEST_TYPE_SHA256: u8 = 1;
/// CSA test vendor ID (`0xFFF1`), used until a real VID is assigned.
pub const TEST_VENDOR_ID: u16 = 0xFFF1;

const TAG_VENDOR_ID: u8 = 0;
const TAG_PRODUCT_ID: u8 = 1;
const TAG_SW_VERSION: u8 = 2;
const TAG_SW_VERSION_STR: u8 = 3;
const TAG_PAYLOAD_SIZE: u8 = 4;
const TAG_MIN_VERSION: u8 = 5;
const TAG_MAX_VERSION: u8 = 6;
const TAG_RELEASE_NOTES: u8 = 7;
const TAG_DIGEST_TYPE: u8 = 8;
const TAG_DIGEST: u8 = 9;

const TLV_CONTEXT_TAG: u8 = 0x20;
const TLV_UINT8: u8 = 0x04;
const TLV_UTF8_1: u8 = 0x0C;
const TLV_BYTES_1: u8 = 0x10;
const TLV_STRUCT: u8 = 0x15;
const TLV_END: u8 = 0x18;

/// Inputs of [`pack_matter_ota`] (mirrors `ota_image_tool.py create` arguments).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterOtaOptions {
    pub vendor_id: u16,
    pub product_id: u16,
    pub software_version: u32,
    pub software_version_string: String,
    pub min_applicable_version: Option<u32>,
    pub max_applicable_version: Option<u32>,
    pub release_notes_url: Option<String>,
}

impl MatterOtaOptions {
    pub fn new(
        vendor_id: u16,
        product_id: u16,
        software_version: u32,
        version_string: &str,
    ) -> Self {
        Self {
            vendor_id,
            product_id,
            software_version,
            software_version_string: version_string.to_string(),
            min_applicable_version: None,
            max_applicable_version: None,
            release_notes_url: None,
        }
    }
}

/// Decoded TLV header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterOtaHeader {
    pub vendor_id: u16,
    pub product_id: u16,
    pub software_version: u32,
    pub software_version_string: String,
    pub payload_size: u64,
    pub min_applicable_version: Option<u32>,
    pub max_applicable_version: Option<u32>,
    pub release_notes_url: Option<String>,
    pub image_digest_type: u8,
    pub image_digest: Vec<u8>,
}

/// A parsed (and digest-verified) `.ota` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterOtaFile {
    pub total_size: u64,
    pub header_size: u32,
    pub header: MatterOtaHeader,
    pub payload: Vec<u8>,
}

fn ota_err(msg: impl Into<String>) -> BundleError {
    BundleError::MatterOta(msg.into())
}

fn put_uint(out: &mut Vec<u8>, tag: u8, v: u64) {
    let (width_code, len) = match v {
        0..=0xFF => (0, 1),
        0x100..=0xFFFF => (1, 2),
        0x1_0000..=0xFFFF_FFFF => (2, 4),
        _ => (3, 8),
    };
    out.push(TLV_CONTEXT_TAG | (TLV_UINT8 + width_code));
    out.push(tag);
    out.extend_from_slice(&v.to_le_bytes()[..len]);
}

fn put_octets(out: &mut Vec<u8>, base_type: u8, tag: u8, data: &[u8]) {
    let n = data.len() as u64;
    let (width_code, len) = match n {
        0..=0xFF => (0, 1),
        0x100..=0xFFFF => (1, 2),
        0x1_0000..=0xFFFF_FFFF => (2, 4),
        _ => (3, 8),
    };
    out.push(TLV_CONTEXT_TAG | (base_type + width_code));
    out.push(tag);
    out.extend_from_slice(&n.to_le_bytes()[..len]);
    out.extend_from_slice(data);
}

/// Wrap `payload` (a signed `MTLG` / `MFFW` / `MFOT`) into a Matter `.ota` image.
pub fn pack_matter_ota(payload: &[u8], opts: &MatterOtaOptions) -> Result<Vec<u8>> {
    let vs = &opts.software_version_string;
    if vs.is_empty() || vs.len() > 64 {
        return Err(ota_err(format!(
            "SoftwareVersionString must be 1..=64 bytes, got {}",
            vs.len()
        )));
    }
    if let Some(url) = &opts.release_notes_url {
        if url.len() > 256 {
            return Err(ota_err("ReleaseNotesURL must be at most 256 bytes"));
        }
    }
    if let (Some(min), Some(max)) = (opts.min_applicable_version, opts.max_applicable_version) {
        if min > max {
            return Err(ota_err(format!(
                "MinApplicableSoftwareVersion {min} > MaxApplicableSoftwareVersion {max}"
            )));
        }
    }

    let digest = Sha256::digest(payload);
    let mut tlv = vec![TLV_STRUCT];
    put_uint(&mut tlv, TAG_VENDOR_ID, u64::from(opts.vendor_id));
    put_uint(&mut tlv, TAG_PRODUCT_ID, u64::from(opts.product_id));
    put_uint(&mut tlv, TAG_SW_VERSION, u64::from(opts.software_version));
    put_octets(&mut tlv, TLV_UTF8_1, TAG_SW_VERSION_STR, vs.as_bytes());
    put_uint(&mut tlv, TAG_PAYLOAD_SIZE, payload.len() as u64);
    if let Some(v) = opts.min_applicable_version {
        put_uint(&mut tlv, TAG_MIN_VERSION, u64::from(v));
    }
    if let Some(v) = opts.max_applicable_version {
        put_uint(&mut tlv, TAG_MAX_VERSION, u64::from(v));
    }
    if let Some(url) = &opts.release_notes_url {
        put_octets(&mut tlv, TLV_UTF8_1, TAG_RELEASE_NOTES, url.as_bytes());
    }
    put_uint(&mut tlv, TAG_DIGEST_TYPE, u64::from(DIGEST_TYPE_SHA256));
    put_octets(&mut tlv, TLV_BYTES_1, TAG_DIGEST, &digest);
    tlv.push(TLV_END);

    let total = MATTER_OTA_PREFIX_LEN + tlv.len() + payload.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&MATTER_OTA_MAGIC.to_le_bytes());
    out.extend_from_slice(&(total as u64).to_le_bytes());
    out.extend_from_slice(&(tlv.len() as u32).to_le_bytes());
    out.extend_from_slice(&tlv);
    out.extend_from_slice(payload);
    Ok(out)
}

pub fn is_matter_ota(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[..4] == MATTER_OTA_MAGIC.to_le_bytes()
}

/// Value of one TLV element we care about.
enum TlvValue<'a> {
    Uint(u64),
    /// Signed integer (never valid for the header fields).
    Int,
    Utf8(&'a str),
    Bytes(&'a [u8]),
    /// Bool, null, float or a (skipped) container.
    Other,
}

struct TlvReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> TlvReader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.buf.len())
            .ok_or_else(|| ota_err("TLV header is truncated"))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn uint_le(&mut self, n: usize) -> Result<u64> {
        let mut b = [0u8; 8];
        b[..n].copy_from_slice(self.take(n)?);
        Ok(u64::from_le_bytes(b))
    }

    /// Reads one element header + value. Returns `None` for an end-of-container marker.
    fn next(&mut self) -> Result<Option<(Option<u64>, TlvValue<'a>)>> {
        let control = self.take(1)?[0];
        let elem = control & 0x1F;
        if elem == TLV_END {
            return Ok(None);
        }
        let tag_len = [0usize, 1, 2, 4, 2, 4, 6, 8][(control >> 5) as usize];
        let tag = match control >> 5 {
            0 => None,
            1 => Some(self.uint_le(1)?),
            _ => {
                // Profile-specific tags never match our context tags.
                self.take(tag_len)?;
                Some(u64::MAX)
            }
        };
        let value = match elem {
            0x00..=0x03 => {
                self.take(1 << elem)?;
                TlvValue::Int
            }
            0x04..=0x07 => TlvValue::Uint(self.uint_le(1 << (elem - 0x04))?),
            0x08 | 0x09 | 0x14 => TlvValue::Other,
            0x0A => {
                self.take(4)?;
                TlvValue::Other
            }
            0x0B => {
                self.take(8)?;
                TlvValue::Other
            }
            0x0C..=0x13 => {
                let utf8 = elem <= 0x0F;
                let width = 1usize << ((elem - if utf8 { 0x0C } else { 0x10 }) as usize);
                let len = usize::try_from(self.uint_le(width)?)
                    .map_err(|_| ota_err("TLV string length overflows"))?;
                let data = self.take(len)?;
                if utf8 {
                    TlvValue::Utf8(
                        std::str::from_utf8(data)
                            .map_err(|_| ota_err("TLV UTF-8 string is not valid UTF-8"))?,
                    )
                } else {
                    TlvValue::Bytes(data)
                }
            }
            0x15..=0x17 => {
                let mut depth = 1usize;
                while depth > 0 {
                    match self.next_raw_container_step()? {
                        Step::Enter => depth += 1,
                        Step::Exit => depth -= 1,
                        Step::Value => {}
                    }
                }
                TlvValue::Other
            }
            other => return Err(ota_err(format!("unknown TLV element type {other:#04x}"))),
        };
        Ok(Some((tag, value)))
    }

    fn next_raw_container_step(&mut self) -> Result<Step> {
        let control = *self
            .buf
            .get(self.pos)
            .ok_or_else(|| ota_err("TLV header is truncated"))?;
        let elem = control & 0x1F;
        if elem == TLV_END {
            self.pos += 1;
            return Ok(Step::Exit);
        }
        if (0x15..=0x17).contains(&elem) {
            self.pos += 1;
            let tag_len = [0usize, 1, 2, 4, 2, 4, 6, 8][(control >> 5) as usize];
            self.take(tag_len)?;
            return Ok(Step::Enter);
        }
        self.next()?;
        Ok(Step::Value)
    }
}

enum Step {
    Enter,
    Exit,
    Value,
}

fn parse_header_tlv(tlv: &[u8]) -> Result<MatterOtaHeader> {
    let mut r = TlvReader { buf: tlv, pos: 0 };
    if r.take(1)?[0] != TLV_STRUCT {
        return Err(ota_err("header is not an anonymous TLV structure"));
    }
    let mut vendor_id = None;
    let mut product_id = None;
    let mut software_version = None;
    let mut software_version_string = None;
    let mut payload_size = None;
    let mut min_applicable_version = None;
    let mut max_applicable_version = None;
    let mut release_notes_url = None;
    let mut image_digest_type = None;
    let mut image_digest = None;

    let as_u16 = |v: u64, what: &str| {
        u16::try_from(v).map_err(|_| ota_err(format!("{what} {v} does not fit 16 bits")))
    };
    let as_u32 = |v: u64, what: &str| {
        u32::try_from(v).map_err(|_| ota_err(format!("{what} {v} does not fit 32 bits")))
    };
    while let Some((tag, value)) = r.next()? {
        match (tag, value) {
            (Some(t), TlvValue::Uint(v)) if t == u64::from(TAG_VENDOR_ID) => {
                vendor_id = Some(as_u16(v, "VendorID")?)
            }
            (Some(t), TlvValue::Uint(v)) if t == u64::from(TAG_PRODUCT_ID) => {
                product_id = Some(as_u16(v, "ProductID")?)
            }
            (Some(t), TlvValue::Uint(v)) if t == u64::from(TAG_SW_VERSION) => {
                software_version = Some(as_u32(v, "SoftwareVersion")?)
            }
            (Some(t), TlvValue::Utf8(s)) if t == u64::from(TAG_SW_VERSION_STR) => {
                software_version_string = Some(s.to_string())
            }
            (Some(t), TlvValue::Uint(v)) if t == u64::from(TAG_PAYLOAD_SIZE) => {
                payload_size = Some(v)
            }
            (Some(t), TlvValue::Uint(v)) if t == u64::from(TAG_MIN_VERSION) => {
                min_applicable_version = Some(as_u32(v, "MinApplicableSoftwareVersion")?)
            }
            (Some(t), TlvValue::Uint(v)) if t == u64::from(TAG_MAX_VERSION) => {
                max_applicable_version = Some(as_u32(v, "MaxApplicableSoftwareVersion")?)
            }
            (Some(t), TlvValue::Utf8(s)) if t == u64::from(TAG_RELEASE_NOTES) => {
                release_notes_url = Some(s.to_string())
            }
            (Some(t), TlvValue::Uint(v)) if t == u64::from(TAG_DIGEST_TYPE) => {
                image_digest_type =
                    Some(u8::try_from(v).map_err(|_| ota_err(format!("ImageDigestType {v}")))?)
            }
            (Some(t), TlvValue::Bytes(b)) if t == u64::from(TAG_DIGEST) => {
                image_digest = Some(b.to_vec())
            }
            (Some(t), TlvValue::Int) if t <= u64::from(TAG_DIGEST) => {
                return Err(ota_err(format!(
                    "context tag {t} must be an unsigned integer"
                )))
            }
            _ => {}
        }
    }
    if r.pos != tlv.len() {
        return Err(ota_err(format!(
            "{} trailing bytes after the TLV header structure",
            tlv.len() - r.pos
        )));
    }
    let missing = |what: &str| ota_err(format!("header is missing {what}"));
    Ok(MatterOtaHeader {
        vendor_id: vendor_id.ok_or_else(|| missing("VendorID"))?,
        product_id: product_id.ok_or_else(|| missing("ProductID"))?,
        software_version: software_version.ok_or_else(|| missing("SoftwareVersion"))?,
        software_version_string: software_version_string
            .ok_or_else(|| missing("SoftwareVersionString"))?,
        payload_size: payload_size.ok_or_else(|| missing("PayloadSize"))?,
        min_applicable_version,
        max_applicable_version,
        release_notes_url,
        image_digest_type: image_digest_type.ok_or_else(|| missing("ImageDigestType"))?,
        image_digest: image_digest.ok_or_else(|| missing("ImageDigest"))?,
    })
}

/// Parse a `.ota` file and verify its sizes and SHA-256 payload digest.
pub fn parse_matter_ota(bytes: &[u8]) -> Result<MatterOtaFile> {
    if bytes.len() < MATTER_OTA_PREFIX_LEN {
        return Err(ota_err(format!("{} bytes is too short", bytes.len())));
    }
    if !is_matter_ota(bytes) {
        return Err(ota_err(format!(
            "bad FileIdentifier {:02x?}, expected 1e f1 ee 1b (0x1BEEF11E)",
            &bytes[..4]
        )));
    }
    let total_size = u64::from_le_bytes(bytes[4..12].try_into().unwrap());
    let header_size = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    if total_size != bytes.len() as u64 {
        return Err(ota_err(format!(
            "TotalSize {total_size} != file size {}",
            bytes.len()
        )));
    }
    let tlv_end = MATTER_OTA_PREFIX_LEN
        .checked_add(header_size as usize)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| ota_err(format!("HeaderSize {header_size} exceeds the file")))?;
    let header = parse_header_tlv(&bytes[MATTER_OTA_PREFIX_LEN..tlv_end])?;
    let payload = &bytes[tlv_end..];
    if header.payload_size != payload.len() as u64 {
        return Err(ota_err(format!(
            "PayloadSize {} != {} payload bytes",
            header.payload_size,
            payload.len()
        )));
    }
    if header.image_digest_type != DIGEST_TYPE_SHA256 {
        return Err(ota_err(format!(
            "unsupported ImageDigestType {} (only 1 = SHA-256)",
            header.image_digest_type
        )));
    }
    let actual = Sha256::digest(payload);
    if header.image_digest != actual.as_slice() {
        return Err(BundleError::DigestMismatch {
            header: hex::encode(&header.image_digest),
            actual: hex::encode(actual),
        });
    }
    Ok(MatterOtaFile {
        total_size,
        header_size,
        header,
        payload: payload.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ota_image_tool.py create -v 0xFFF1 -p 0x8001 -vn 2 -vs "1.0.2" -mi 1 -da sha256`
    /// over the 12-byte payload `MTLGabcdefgh`.
    const GOLDEN: &str = "1ef1ee1b5d0000000000000041000000152500f1ff250101802402022c0305312e302e3224040c24050124080130092016b07de225ad181e8d41e0d738a41cb3607a09f6b039f5cfe5a7e9b650d32d8c184d544c476162636465666768";

    fn golden_opts() -> MatterOtaOptions {
        MatterOtaOptions {
            min_applicable_version: Some(1),
            ..MatterOtaOptions::new(0xFFF1, 0x8001, 2, "1.0.2")
        }
    }

    #[test]
    fn reproduces_ota_image_tool_golden_vector() {
        let image = pack_matter_ota(b"MTLGabcdefgh", &golden_opts()).unwrap();
        assert_eq!(image.len(), 93);
        assert_eq!(hex::encode(&image), GOLDEN);
        assert_eq!(&image[..4], &[0x1e, 0xf1, 0xee, 0x1b]);
    }

    #[test]
    fn parses_golden_vector() {
        let f = parse_matter_ota(&hex::decode(GOLDEN).unwrap()).unwrap();
        assert_eq!(f.total_size, 93);
        assert_eq!(f.header_size, 0x41);
        assert_eq!(f.header.vendor_id, 0xFFF1);
        assert_eq!(f.header.product_id, 0x8001);
        assert_eq!(f.header.software_version, 2);
        assert_eq!(f.header.software_version_string, "1.0.2");
        assert_eq!(f.header.payload_size, 12);
        assert_eq!(f.header.min_applicable_version, Some(1));
        assert_eq!(f.header.max_applicable_version, None);
        assert_eq!(f.header.image_digest_type, DIGEST_TYPE_SHA256);
        assert_eq!(f.payload, b"MTLGabcdefgh");
    }

    #[test]
    fn roundtrips_wide_integers_and_optional_fields() {
        let payload: Vec<u8> = (0..70_000u32).map(|i| i as u8).collect();
        let opts = MatterOtaOptions {
            min_applicable_version: Some(0x1_0000),
            max_applicable_version: Some(0x1234_5678),
            release_notes_url: Some("https://example.com/notes".into()),
            ..MatterOtaOptions::new(0x0001, 0xFFFE, 0x1234_5678, "2026.12.1")
        };
        let image = pack_matter_ota(&payload, &opts).unwrap();
        // VendorID 1 is encoded in the minimal 1-byte width.
        assert_eq!(&image[17..20], &[0x24, 0x00, 0x01]);
        let f = parse_matter_ota(&image).unwrap();
        assert_eq!(f.header.vendor_id, 1);
        assert_eq!(f.header.product_id, 0xFFFE);
        assert_eq!(f.header.software_version, 0x1234_5678);
        assert_eq!(f.header.payload_size, 70_000);
        assert_eq!(f.header.min_applicable_version, Some(0x1_0000));
        assert_eq!(f.header.max_applicable_version, Some(0x1234_5678));
        assert_eq!(
            f.header.release_notes_url.as_deref(),
            Some("https://example.com/notes")
        );
        assert_eq!(f.payload, payload);
    }

    #[test]
    fn detects_corruption() {
        let good = hex::decode(GOLDEN).unwrap();
        let mut t = good.clone();
        *t.last_mut().unwrap() ^= 1;
        assert!(matches!(
            parse_matter_ota(&t),
            Err(BundleError::DigestMismatch { .. })
        ));
        assert!(parse_matter_ota(&good[..92]).is_err(), "TotalSize");
        let mut t = good.clone();
        t[0] = 0;
        assert!(parse_matter_ota(&t).is_err(), "magic");
        let mut t = good.clone();
        t[12] = 0x50;
        assert!(parse_matter_ota(&t).is_err(), "HeaderSize");
        assert!(pack_matter_ota(b"x", &MatterOtaOptions::new(1, 1, 1, "")).is_err());
    }

    #[test]
    fn skips_unknown_tags_and_containers() {
        let good = hex::decode(GOLDEN).unwrap();
        // Insert `ctx 20: { ctx 1: u8 7, ctx 2: [] }` and a bool before the digest type.
        let insert = [0x35, 20, 0x24, 1, 7, 0x36, 2, 0x18, 0x18, 0x28, 21];
        let tlv = &good[16..16 + 0x41];
        let at = tlv
            .windows(3)
            .position(|w| w == [0x24, 0x08, 0x01])
            .unwrap();
        let mut new_tlv = tlv[..at].to_vec();
        new_tlv.extend_from_slice(&insert);
        new_tlv.extend_from_slice(&tlv[at..]);
        let mut image = good[..4].to_vec();
        let total = 16 + new_tlv.len() + 12;
        image.extend_from_slice(&(total as u64).to_le_bytes());
        image.extend_from_slice(&(new_tlv.len() as u32).to_le_bytes());
        image.extend_from_slice(&new_tlv);
        image.extend_from_slice(b"MTLGabcdefgh");
        let f = parse_matter_ota(&image).unwrap();
        assert_eq!(f.header.software_version_string, "1.0.2");
    }
}
