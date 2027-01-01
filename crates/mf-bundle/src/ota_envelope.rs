//! Unified signed OTA envelope (`shared/include/mf_abi.h` §3, `mf_ota_header_t`).
//!
//! ```text
//! MFFW: [ 128-byte header | firmware.bin (0xE9 ESP app image) ]
//! MFOT: [ 128-byte header | firmware.bin | embedded signed MTLG logic.lbc ]
//! ```
//!
//! The Ed25519 signature in bytes `[8 .. 72)` covers `[72 .. 128 + fw_len + logic_len)`. Every OTA
//! transport (Matter BDX `.ota` payload and HTTP `POST /api/ota`) accepts only `MFFW` and `MFOT` signed
//! with the device's `fctry` logic key, whole or as a [delta](crate::delta).

use ed25519_dalek::{Signature, Signer};
use sha2::{Digest, Sha256};

use crate::{
    sign::{SigningKey, VerifyingKey},
    verify_bundle, BundleError, LogicHeader, Result, MF_LOGIC_ABI_VERSION, MF_LOGIC_HEADER_LEN,
    MF_LOGIC_MAGIC,
};

pub const MF_OTA_MAGIC_FW: [u8; 4] = *b"MFFW";
pub const MF_OTA_MAGIC_COMBO: [u8; 4] = *b"MFOT";
/// `MF_OTA_MAGIC_FW` as the little-endian `u32` from `mf_abi.h`.
pub const MF_OTA_MAGIC_FW_U32: u32 = 0x5746_464D;
/// `MF_OTA_MAGIC_COMBO` as the little-endian `u32` from `mf_abi.h`.
pub const MF_OTA_MAGIC_COMBO_U32: u32 = 0x544F_464D;
pub const MF_OTA_HEADER_LEN: usize = 128;
/// The Ed25519 signature covers `[MF_OTA_SIGNED_OFF .. total_len)`.
pub const MF_OTA_SIGNED_OFF: usize = 72;
/// First byte of every ESP-IDF app image (`ESP_IMAGE_HEADER_MAGIC`).
pub const ESP_IMAGE_MAGIC: u8 = 0xE9;
/// `esp_image_header_t` + extended header (`chip_id` lives at bytes 12..14).
pub const ESP_IMAGE_HEADER_LEN: usize = 24;

/// Matter ProductIDs handed out by [`product_id_for_name`] (`0x8001..=0xFFFE`, the
/// test-vendor-safe upper half, avoiding the reserved `0x0000` / `0xFFFF`).
pub const PRODUCT_ID_MIN: u16 = 0x8001;
pub const PRODUCT_ID_MAX: u16 = 0xFFFE;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OtaKind {
    /// `MFFW` — signed firmware only.
    Firmware,
    /// `MFOT` — signed firmware + embedded `MTLG` logic bundle.
    Combo,
}

impl OtaKind {
    pub fn magic(self) -> [u8; 4] {
        match self {
            OtaKind::Firmware => MF_OTA_MAGIC_FW,
            OtaKind::Combo => MF_OTA_MAGIC_COMBO,
        }
    }

    pub fn from_magic(magic: [u8; 4]) -> Option<Self> {
        match &magic {
            b"MFFW" => Some(OtaKind::Firmware),
            b"MFOT" => Some(OtaKind::Combo),
            _ => None,
        }
    }

    /// `"mffw"` / `"fw"` / `"firmware"` or `"mfot"` / `"combo"` (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "mffw" | "fw" | "firmware" => Some(OtaKind::Firmware),
            "mfot" | "combo" => Some(OtaKind::Combo),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            OtaKind::Firmware => "MFFW",
            OtaKind::Combo => "MFOT",
        }
    }
}

/// Rust mirror of the packed 128-byte `mf_ota_header_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaHeader {
    pub kind: OtaKind,
    pub header_len: u32,
    pub signature: [u8; 64],
    pub abi_version: u32,
    pub ota_seq: u32,
    pub chip_id: u16,
    pub product_id: u16,
    pub fw_len: u32,
    pub logic_len: u32,
    pub fw_stdlib_fp: [u8; 8],
    pub fw_cluster_mask: u32,
    pub reserved: [u8; 24],
}

fn u16_at(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

fn envelope_err(msg: impl Into<String>) -> BundleError {
    BundleError::Envelope(msg.into())
}

impl OtaHeader {
    /// Total envelope length the header describes (`header_len + fw_len + logic_len`).
    pub fn total_len(&self) -> u64 {
        u64::from(self.header_len) + u64::from(self.fw_len) + u64::from(self.logic_len)
    }

    pub fn to_bytes(&self) -> [u8; MF_OTA_HEADER_LEN] {
        let mut b = [0u8; MF_OTA_HEADER_LEN];
        b[0..4].copy_from_slice(&self.kind.magic());
        b[4..8].copy_from_slice(&self.header_len.to_le_bytes());
        b[8..72].copy_from_slice(&self.signature);
        b[72..76].copy_from_slice(&self.abi_version.to_le_bytes());
        b[76..80].copy_from_slice(&self.ota_seq.to_le_bytes());
        b[80..82].copy_from_slice(&self.chip_id.to_le_bytes());
        b[82..84].copy_from_slice(&self.product_id.to_le_bytes());
        b[84..88].copy_from_slice(&self.fw_len.to_le_bytes());
        b[88..92].copy_from_slice(&self.logic_len.to_le_bytes());
        b[92..100].copy_from_slice(&self.fw_stdlib_fp);
        b[100..104].copy_from_slice(&self.fw_cluster_mask.to_le_bytes());
        b[104..128].copy_from_slice(&self.reserved);
        b
    }

    /// Parse and validate the fixed fields (magic, header_len, abi_version, reserved).
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() < MF_OTA_HEADER_LEN {
            return Err(envelope_err(format!(
                "{} bytes is shorter than the {MF_OTA_HEADER_LEN}-byte header",
                b.len()
            )));
        }
        let magic: [u8; 4] = b[0..4].try_into().unwrap();
        let kind = OtaKind::from_magic(magic).ok_or(BundleError::BadOtaMagic(magic))?;
        let h = Self {
            kind,
            header_len: u32_at(b, 4),
            signature: b[8..72].try_into().unwrap(),
            abi_version: u32_at(b, 72),
            ota_seq: u32_at(b, 76),
            chip_id: u16_at(b, 80),
            product_id: u16_at(b, 82),
            fw_len: u32_at(b, 84),
            logic_len: u32_at(b, 88),
            fw_stdlib_fp: b[92..100].try_into().unwrap(),
            fw_cluster_mask: u32_at(b, 100),
            reserved: b[104..128].try_into().unwrap(),
        };
        if h.header_len as usize != MF_OTA_HEADER_LEN {
            return Err(envelope_err(format!(
                "header_len {} != {MF_OTA_HEADER_LEN}",
                h.header_len
            )));
        }
        if h.abi_version != MF_LOGIC_ABI_VERSION {
            return Err(BundleError::BadAbiVersion(h.abi_version));
        }
        if h.reserved.iter().any(|&x| x != 0) {
            return Err(envelope_err("reserved[24] must be zero"));
        }
        Ok(h)
    }
}

/// Everything needed to pack an `MFFW` / `MFOT` envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtaEnvelope {
    pub kind: OtaKind,
    /// Strictly monotonic; doubles as the Matter `SoftwareVersion`.
    pub ota_seq: u32,
    pub chip_id: u16,
    pub product_id: u16,
    pub fw_stdlib_fp: [u8; 8],
    pub fw_cluster_mask: u32,
    /// Raw `0xE9` ESP-IDF app image (`firmware.bin`).
    pub firmware: Vec<u8>,
    /// Signed `MTLG` bundle (`MFOT` only; empty for `MFFW`).
    pub logic: Vec<u8>,
}

/// A parsed `MFFW` / `MFOT` envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedEnvelope {
    pub header: OtaHeader,
    pub firmware: Vec<u8>,
    pub logic: Vec<u8>,
}

fn check_parts(kind: OtaKind, firmware: &[u8], logic: &[u8]) -> Result<()> {
    if firmware.len() < ESP_IMAGE_HEADER_LEN || firmware[0] != ESP_IMAGE_MAGIC {
        return Err(envelope_err(
            "firmware must be an ESP-IDF app image (0xE9 magic, at least the 24-byte header)",
        ));
    }
    match kind {
        OtaKind::Firmware if !logic.is_empty() => Err(envelope_err(
            "MFFW envelopes carry no logic bundle (logic_len must be 0)",
        )),
        OtaKind::Combo => {
            let h = LogicHeader::from_bytes(logic)
                .map_err(|e| envelope_err(format!("embedded logic bundle: {e}")))?;
            if h.total_len as usize != logic.len() {
                return Err(envelope_err(format!(
                    "embedded logic bundle total_len {} != logic_len {}",
                    h.total_len,
                    logic.len()
                )));
            }
            Ok(())
        }
        OtaKind::Firmware => Ok(()),
    }
}

impl OtaEnvelope {
    /// The header this envelope serializes to (all-zero signature).
    pub fn header(&self) -> Result<OtaHeader> {
        let to_u32 = |what: &str, v: usize| {
            u32::try_from(v).map_err(|_| envelope_err(format!("{what} is too large ({v} bytes)")))
        };
        Ok(OtaHeader {
            kind: self.kind,
            header_len: MF_OTA_HEADER_LEN as u32,
            signature: [0; 64],
            abi_version: MF_LOGIC_ABI_VERSION,
            ota_seq: self.ota_seq,
            chip_id: self.chip_id,
            product_id: self.product_id,
            fw_len: to_u32("firmware", self.firmware.len())?,
            logic_len: to_u32("logic bundle", self.logic.len())?,
            fw_stdlib_fp: self.fw_stdlib_fp,
            fw_cluster_mask: self.fw_cluster_mask,
            reserved: [0; 24],
        })
    }

    pub fn encode_unsigned(&self) -> Result<Vec<u8>> {
        check_parts(self.kind, &self.firmware, &self.logic)?;
        let header = self.header()?;
        let mut out = Vec::with_capacity(header.total_len() as usize);
        out.extend_from_slice(&header.to_bytes());
        out.extend_from_slice(&self.firmware);
        out.extend_from_slice(&self.logic);
        Ok(out)
    }

    pub fn encode_signed(&self, key: &SigningKey) -> Result<Vec<u8>> {
        let mut out = self.encode_unsigned()?;
        sign_envelope(&mut out, key)?;
        Ok(out)
    }
}

/// Parse and structurally validate an `MFFW` / `MFOT` envelope (does NOT check signatures;
/// see [`verify_envelope`]).
pub fn decode_envelope(bytes: &[u8]) -> Result<DecodedEnvelope> {
    let header = OtaHeader::from_bytes(bytes)?;
    if header.total_len() != bytes.len() as u64 {
        return Err(envelope_err(format!(
            "header describes {} bytes (128 + fw_len {} + logic_len {}) but the file has {}",
            header.total_len(),
            header.fw_len,
            header.logic_len,
            bytes.len()
        )));
    }
    let fw_end = MF_OTA_HEADER_LEN + header.fw_len as usize;
    let firmware = &bytes[MF_OTA_HEADER_LEN..fw_end];
    let logic = &bytes[fw_end..];
    check_parts(header.kind, firmware, logic)?;
    Ok(DecodedEnvelope {
        header,
        firmware: firmware.to_vec(),
        logic: logic.to_vec(),
    })
}

fn signed_region(bytes: &[u8]) -> Result<&[u8]> {
    let header = OtaHeader::from_bytes(bytes)?;
    if header.total_len() != bytes.len() as u64 {
        return Err(envelope_err(format!(
            "header describes {} bytes but the buffer has {}",
            header.total_len(),
            bytes.len()
        )));
    }
    Ok(&bytes[MF_OTA_SIGNED_OFF..])
}

/// Sign `[72 .. total_len)` in place, writing the signature into bytes `[8 .. 72)`.
pub fn sign_envelope(bytes: &mut [u8], key: &SigningKey) -> Result<()> {
    let sig = key.sign(signed_region(bytes)?);
    bytes[8..72].copy_from_slice(&sig.to_bytes());
    Ok(())
}

/// Verify the envelope signature and, for `MFOT`, the embedded `MTLG` signature (same key).
pub fn verify_envelope(bytes: &[u8], key: &VerifyingKey) -> Result<()> {
    let region = signed_region(bytes)?;
    let sig = Signature::from_bytes(bytes[8..72].try_into().unwrap());
    key.verify_strict(region, &sig)
        .map_err(|_| BundleError::BadSignature)?;
    let decoded = decode_envelope(bytes)?;
    if decoded.header.kind == OtaKind::Combo {
        verify_bundle(&decoded.logic, key)?;
    }
    Ok(())
}

/// What a signed MatterForge OTA payload contains (by magic).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PayloadKind {
    /// `MTLG` — `logic.lbc` only, which devices do not take alone.
    Logic,
    /// `MFFW` — firmware only.
    Firmware,
    /// `MFOT` — firmware + logic.
    Combo,
    /// `MFD1` — one of the two before, as the difference to the firmware of the device.
    Delta,
}

impl PayloadKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PayloadKind::Logic => "MTLG",
            PayloadKind::Firmware => "MFFW",
            PayloadKind::Combo => "MFOT",
            PayloadKind::Delta => "MFD1",
        }
    }
}

pub fn detect_payload(bytes: &[u8]) -> Option<PayloadKind> {
    let magic: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    if magic == MF_LOGIC_MAGIC && bytes.len() >= MF_LOGIC_HEADER_LEN {
        return Some(PayloadKind::Logic);
    }
    if magic == crate::delta::MF_DELTA_MAGIC {
        return Some(PayloadKind::Delta);
    }
    match OtaKind::from_magic(magic)? {
        OtaKind::Firmware => Some(PayloadKind::Firmware),
        OtaKind::Combo => Some(PayloadKind::Combo),
    }
}

/// Deterministic Matter ProductID for a device name, in `0x8001..=0xFFFE`, so every MatterForge
/// project gets its own PID (Home Assistant / OTA providers match images by VID + PID).
pub fn product_id_for_name(name: &str) -> u16 {
    let digest = Sha256::new()
        .chain_update(b"matterforge-product-id-v1\0")
        .chain_update(name.as_bytes())
        .finalize();
    let v = u32::from_le_bytes(digest[..4].try_into().unwrap());
    let span = u32::from(PRODUCT_ID_MAX - PRODUCT_ID_MIN) + 1;
    PRODUCT_ID_MIN + (v % span) as u16
}

const CHIP_IDS: [(&str, u16); 12] = [
    ("esp32", 0x0000),
    ("esp32s2", 0x0002),
    ("esp32c3", 0x0005),
    ("esp32s3", 0x0009),
    ("esp32c2", 0x000C),
    ("esp32c6", 0x000D),
    ("esp32h2", 0x0010),
    ("esp32p4", 0x0012),
    ("esp32c61", 0x0014),
    ("esp32c5", 0x0017),
    ("esp32h4", 0x001C),
    ("esp32s31", 0x0020),
];

/// ESP image-header chip ID (`esp_chip_id_t`) for a chip name like `"esp32c6"` / `"ESP32-C6"`.
pub fn chip_id_for_name(chip: &str) -> Option<u16> {
    let norm: String = chip
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .collect::<String>()
        .to_ascii_lowercase();
    CHIP_IDS.iter().find(|(n, _)| *n == norm).map(|(_, id)| *id)
}

pub fn chip_name_for_id(id: u16) -> Option<&'static str> {
    CHIP_IDS.iter().find(|(_, i)| *i == id).map(|(n, _)| *n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ConfigSection, EndpointConfig, LogicBundle, RoutesSection, JS_BYTECODE_MAGIC,
        JS_BYTECODE_VERSION_32, MF_STDLIB_FINGERPRINT,
    };

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn firmware() -> Vec<u8> {
        let mut fw = vec![ESP_IMAGE_MAGIC, 3, 2, 0x20];
        fw.extend((0..509u32).map(|i| (i * 31) as u8));
        fw
    }

    fn logic() -> Vec<u8> {
        let mut bc = JS_BYTECODE_MAGIC.to_le_bytes().to_vec();
        bc.extend_from_slice(&JS_BYTECODE_VERSION_32.to_le_bytes());
        bc.extend_from_slice(&[0; 12]);
        let config = ConfigSection {
            endpoints: vec![EndpointConfig {
                local_id: 1,
                device_type_id: 0x0100,
                slug: "light".into(),
                name: "Light".into(),
                cluster_ids: vec![0x0006],
            }],
            buses: vec![],
        };
        LogicBundle::new(9, true, config, RoutesSection::default(), bc)
            .encode_signed(&key())
            .unwrap()
    }

    fn envelope(kind: OtaKind) -> OtaEnvelope {
        OtaEnvelope {
            kind,
            ota_seq: 0x0102_0304,
            chip_id: 0x000D,
            product_id: 0x8123,
            fw_stdlib_fp: MF_STDLIB_FINGERPRINT,
            fw_cluster_mask: 0b1011,
            firmware: firmware(),
            logic: if kind == OtaKind::Combo {
                logic()
            } else {
                vec![]
            },
        }
    }

    #[test]
    fn header_layout_is_byte_exact() {
        let bytes = envelope(OtaKind::Combo).encode_signed(&key()).unwrap();
        let fw_len = firmware().len() as u32;
        let logic_len = logic().len() as u32;
        assert_eq!(&bytes[0..4], b"MFOT");
        assert_eq!(u32_at(&bytes, 0), MF_OTA_MAGIC_COMBO_U32);
        assert_eq!(u32_at(&bytes, 4), 128);
        assert_eq!(u32_at(&bytes, 72), 0x0001_0000);
        assert_eq!(u32_at(&bytes, 76), 0x0102_0304);
        assert_eq!(u16_at(&bytes, 80), 0x000D);
        assert_eq!(u16_at(&bytes, 82), 0x8123);
        assert_eq!(u32_at(&bytes, 84), fw_len);
        assert_eq!(u32_at(&bytes, 88), logic_len);
        assert_eq!(&bytes[92..100], &MF_STDLIB_FINGERPRINT);
        assert_eq!(u32_at(&bytes, 100), 0b1011);
        assert!(bytes[104..128].iter().all(|&b| b == 0));
        assert_eq!(bytes.len(), 128 + fw_len as usize + logic_len as usize);
        assert_eq!(bytes[128], ESP_IMAGE_MAGIC);
        assert_eq!(&bytes[128 + fw_len as usize..][..4], b"MTLG");

        let fw = envelope(OtaKind::Firmware).encode_signed(&key()).unwrap();
        assert_eq!(&fw[0..4], b"MFFW");
        assert_eq!(u32_at(&fw, 0), MF_OTA_MAGIC_FW_U32);
        assert_eq!(u32_at(&fw, 88), 0);
        assert_eq!(fw.len(), 128 + fw_len as usize);
    }

    #[test]
    fn sign_verify_roundtrip_and_tamper_detection() {
        for kind in [OtaKind::Firmware, OtaKind::Combo] {
            let env = envelope(kind);
            let bytes = env.encode_signed(&key()).unwrap();
            let vk = key().verifying_key();
            verify_envelope(&bytes, &vk).unwrap();
            let decoded = decode_envelope(&bytes).unwrap();
            assert_eq!(decoded.header.kind, kind);
            assert_eq!(decoded.firmware, env.firmware);
            assert_eq!(decoded.logic, env.logic);
            assert_eq!(decoded.header.to_bytes()[..], bytes[..128]);

            // Signed fields and payload are covered; the unsigned prefix is not re-signable.
            for off in [72, 80, 100, 127, 128, bytes.len() - 1] {
                let mut t = bytes.clone();
                t[off] ^= 0x01;
                assert!(verify_envelope(&t, &vk).is_err(), "{kind:?} @ {off}");
            }
            let other = SigningKey::from_bytes(&[8u8; 32]).verifying_key();
            assert!(matches!(
                verify_envelope(&bytes, &other),
                Err(BundleError::BadSignature)
            ));
            assert_eq!(detect_payload(&bytes).unwrap().as_str(), kind.as_str());
        }
        assert_eq!(detect_payload(&logic()), Some(PayloadKind::Logic));
    }

    #[test]
    fn combo_requires_embedded_logic_signed_by_same_key() {
        let mut env = envelope(OtaKind::Combo);
        let foreign = SigningKey::from_bytes(&[9u8; 32]);
        env.logic = {
            let mut l = logic();
            crate::sign_bundle(&mut l, &foreign).unwrap();
            l
        };
        let bytes = env.encode_signed(&key()).unwrap();
        assert!(verify_envelope(&bytes, &key().verifying_key()).is_err());
    }

    #[test]
    fn structural_validation() {
        let mut env = envelope(OtaKind::Firmware);
        env.logic = logic();
        assert!(env.encode_unsigned().is_err(), "MFFW with logic");
        let mut env = envelope(OtaKind::Combo);
        env.logic.clear();
        assert!(env.encode_unsigned().is_err(), "MFOT without logic");
        let mut env = envelope(OtaKind::Firmware);
        env.firmware[0] = 0;
        assert!(env.encode_unsigned().is_err(), "non-0xE9 firmware");

        let bytes = envelope(OtaKind::Combo).encode_signed(&key()).unwrap();
        assert!(decode_envelope(&bytes[..bytes.len() - 1]).is_err());
        let mut t = bytes.clone();
        t[110] = 1;
        assert!(decode_envelope(&t).is_err(), "reserved");
        let mut t = bytes.clone();
        t[0..4].copy_from_slice(b"MFXX");
        assert!(matches!(
            decode_envelope(&t),
            Err(BundleError::BadOtaMagic(_))
        ));
    }

    #[test]
    fn product_ids_are_deterministic_and_in_range() {
        assert_eq!(
            product_id_for_name("living-room"),
            product_id_for_name("living-room")
        );
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..2000 {
            let pid = product_id_for_name(&format!("device-{i}"));
            assert!((PRODUCT_ID_MIN..=PRODUCT_ID_MAX).contains(&pid));
            seen.insert(pid);
        }
        assert!(seen.len() > 1900, "poor spread: {}", seen.len());
        assert_ne!(product_id_for_name("demo"), product_id_for_name("Demo"));
    }

    #[test]
    fn chip_ids_match_esp_image_header() {
        assert_eq!(chip_id_for_name("esp32c6"), Some(0x000D));
        assert_eq!(chip_id_for_name("ESP32-C3"), Some(0x0005));
        assert_eq!(chip_id_for_name("esp32h2"), Some(0x0010));
        assert_eq!(chip_id_for_name("esp32s3"), Some(0x0009));
        assert_eq!(chip_name_for_id(0x000D), Some("esp32c6"));
        assert_eq!(chip_id_for_name("esp8266"), None);
    }
}
