//! What devices take, byte for byte: `logic.lbc` (`DESIGN.md §2.2` and `shared/include/mf_abi.h`), its Ed25519 signature, and
//! * [`ota_envelope`]: `MFOT`, a signed update,
//! * [`delta`]: `MFD1`, an update as the difference to the firmware a device runs,
//! * [`matter_ota`]: CSA Matter `.ota` files around them,
//! * [`nvs`]: the factory data, `fctry.bin`.

pub mod delta;
mod firmware_store;
mod header;
pub mod matter_ota;
pub mod nvs;
pub mod ota_envelope;
mod sections;
mod sign;

pub use delta::{apply_delta, firmware_id, make_delta, takes_delta};
pub use firmware_store::FirmwareStore;
pub use header::LogicHeader;
pub use matter_ota::{matter_ota_payload, pack_matter_ota};
pub use nvs::{generate_fctry_nvs, is_valid_matter_passcode, DEFAULT_MATTER_PRODUCT_ID};
pub use ota_envelope::{
    chip_id_for_name, decode_envelope, product_id_for_name, verify_envelope, DecodedEnvelope,
    OtaEnvelope, OtaHeader,
};
pub use sections::{
    AcDimmerCfg, BusConfig, BusKind, ConfigSection, EndpointConfig, RouteEntry, RoutesSection,
    SourceKind, UartCfg,
};
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub use sign::generate_keypair;
pub use sign::{
    keypair_from_seed, load_signing_key, parse_signing_key, signing_key_to_hex, verify_bundle,
    verifying_key_hex, SigningKey, VerifyingKey,
};

use sha2::{Digest, Sha256};

const MF_LOGIC_MAGIC: [u8; 4] = *b"MTLG";
const MF_LOGIC_ABI_VERSION: u32 = 0x0001_0000;
const MF_LOGIC_HEADER_LEN: usize = 144;
/// The Ed25519 signature covers `[MF_LOGIC_SIGNED_OFF .. total_len)`.
const MF_LOGIC_SIGNED_OFF: usize = 72;
/// Each `logic_a` / `logic_b` partition is 64 KiB.
pub const MF_LOGIC_PARTITION_SIZE: usize = 0x1_0000;

/// `JS_BYTECODE_MAGIC` from `mquickjs.h`.
pub const JS_BYTECODE_MAGIC: u16 = 0xacfb;
/// `JS_BYTECODE_VERSION_32` — version emitted by `JS_PrepareBytecode64to32()`.
pub const JS_BYTECODE_VERSION_32: u16 = 0x0001;

/// Read at compile time from the very file the firmware build consumes, so the CLI and firmware can never drift.
pub const MF_STDLIB_FINGERPRINT_HEX: &str =
    include_str!("../../../shared/mquickjs/generated/mf_stdlib_fingerprint.txt");

pub const MF_STDLIB_FINGERPRINT: [u8; 8] = parse_fingerprint(MF_STDLIB_FINGERPRINT_HEX);

const fn hex_nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => panic!("mf_stdlib_fingerprint.txt contains a non-hex character"),
    }
}

const fn parse_fingerprint(s: &str) -> [u8; 8] {
    let b = s.as_bytes();
    assert!(
        b.len() >= 16,
        "mf_stdlib_fingerprint.txt must hold 16 hex chars"
    );
    let mut out = [0u8; 8];
    let mut i = 0;
    while i < 8 {
        out[i] = (hex_nibble(b[2 * i]) << 4) | hex_nibble(b[2 * i + 1]);
        i += 1;
    }
    out
}

#[derive(Debug, thiserror::Error)]
pub enum BundleError {
    #[error("bundle too short: {0} bytes (header is {MF_LOGIC_HEADER_LEN})")]
    TooShort(usize),
    #[error("bad magic {0:02x?}, expected \"MTLG\"")]
    BadMagic([u8; 4]),
    #[error("unexpected header_len {0}, expected {MF_LOGIC_HEADER_LEN}")]
    BadHeaderLen(u32),
    #[error("unsupported abi_version {0:#010x}, expected {MF_LOGIC_ABI_VERSION:#010x}")]
    BadAbiVersion(u32),
    #[error("total_len {header} does not match buffer length {actual}")]
    LengthMismatch { header: u32, actual: usize },
    #[error("reserved field must be 0, got {0:#x}")]
    ReservedNonZero(u32),
    #[error("malformed {0} section: {1}")]
    Malformed(&'static str, String),
    #[error("Ed25519 signature verification failed")]
    BadSignature,
    #[error("invalid key: {0}")]
    BadKey(String),
    #[error("bundle is {0} bytes, which exceeds the 64 KiB logic partition")]
    TooLarge(usize),
    #[error("bad OTA envelope magic {0:02x?}, expected \"MFOT\"")]
    BadOtaMagic([u8; 4]),
    #[error("malformed OTA envelope: {0}")]
    Envelope(String),
    #[error("NVS: {0}")]
    Nvs(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = BundleError> = std::result::Result<T, E>;

/// Everything needed to pack a `logic.lbc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicBundle {
    pub bundle_seq: u64,
    pub mquickjs_bc_version: u16,
    pub config: ConfigSection,
    pub routes: RoutesSection,
    /// Canonical `base_addr == 0` 32-bit mquickjs bytecode (`JSBytecodeHeader32` + heap image).
    pub bytecode: Vec<u8>,
}

const fn align4(v: usize) -> usize {
    (v + 3) & !3
}

impl LogicBundle {
    /// Serialize with an all-zero signature. Sections are 4-byte aligned
    /// (padding is zero and covered by the signature). Fails if the result does not fit a 64 KiB logic slot.
    pub(crate) fn encode_unsigned(&self) -> Result<Vec<u8>> {
        let config = self.config.encode()?;
        let routes = self.routes.encode()?;

        let config_offset = MF_LOGIC_HEADER_LEN;
        let routes_offset = align4(config_offset + config.len());
        let bytecode_offset = align4(routes_offset + routes.len());
        let total_len = bytecode_offset + self.bytecode.len();
        if total_len > MF_LOGIC_PARTITION_SIZE {
            return Err(BundleError::TooLarge(total_len));
        }

        let header = LogicHeader {
            header_len: MF_LOGIC_HEADER_LEN as u32,
            signature: [0u8; 64],
            abi_version: MF_LOGIC_ABI_VERSION,
            bundle_seq: self.bundle_seq,
            total_len: total_len as u32,
            mquickjs_bc_version: self.mquickjs_bc_version,
            stdlib_fingerprint: MF_STDLIB_FINGERPRINT,
            topology_hash: topology_hash(&self.config.endpoints),
            config_offset: config_offset as u32,
            config_len: config.len() as u32,
            routes_offset: routes_offset as u32,
            routes_len: routes.len() as u32,
            bytecode_offset: bytecode_offset as u32,
            bytecode_len: self.bytecode.len() as u32,
            reserved: 0,
        };

        let mut out = vec![0u8; total_len];
        out[..MF_LOGIC_HEADER_LEN].copy_from_slice(&header.to_bytes());
        out[config_offset..config_offset + config.len()].copy_from_slice(&config);
        out[routes_offset..routes_offset + routes.len()].copy_from_slice(&routes);
        out[bytecode_offset..].copy_from_slice(&self.bytecode);
        Ok(out)
    }

    pub fn encode_signed(&self, key: &SigningKey) -> Result<Vec<u8>> {
        let mut out = self.encode_unsigned()?;
        sign::sign_bundle(&mut out, key)?;
        Ok(out)
    }
}

/// `SHA-256[0..16]` over the canonical Matter topology: for every endpoint
/// (sorted by `local_id`): `u16 local_id, u16 device_type_id, u8 slug_len,
/// slug, u8 cluster_count, u32 cluster_ids (sorted)`, all little-endian.
/// Display names are deliberately excluded so renaming does not change topology.
fn topology_hash(endpoints: &[EndpointConfig]) -> [u8; 16] {
    let mut eps: Vec<&EndpointConfig> = endpoints.iter().collect();
    eps.sort_by_key(|e| e.local_id);
    let mut h = Sha256::new();
    h.update(b"mf-topology-v1");
    for ep in eps {
        h.update(ep.local_id.to_le_bytes());
        h.update(ep.device_type_id.to_le_bytes());
        h.update([ep.slug.len() as u8]);
        h.update(ep.slug.as_bytes());
        let mut ids = ep.cluster_ids.clone();
        ids.sort_unstable();
        h.update([ids.len() as u8]);
        for id in ids {
            h.update(id.to_le_bytes());
        }
    }
    let digest = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bundle() -> LogicBundle {
        let config = ConfigSection {
            endpoints: vec![
                EndpointConfig {
                    local_id: 1,
                    device_type_id: 0x0100,
                    slug: "floor-lamp/light".into(),
                    name: "Floor Lamp".into(),
                    cluster_ids: vec![0x0006],
                },
                EndpointConfig {
                    local_id: 2,
                    device_type_id: 0x0302,
                    slug: "bme/temp".into(),
                    name: "Temperature".into(),
                    cluster_ids: vec![0x0402],
                },
            ],
            buses: vec![
                BusConfig::i2c(1, 6, 7, 400_000, 150),
                BusConfig::gpio_in(2, 9, 1, true, 30),
            ],
        };
        let routes = RoutesSection {
            routes: vec![RouteEntry {
                source_id: 2,
                source_kind: SourceKind::GpioClick,
                cluster: 0,
                handler_id: 1,
                param: 0,
            }],
        };
        LogicBundle {
            bundle_seq: 42,
            mquickjs_bc_version: JS_BYTECODE_VERSION_32,
            config,
            routes,
            bytecode: vec![0xfb, 0xac, 1, 0, 0, 0, 0, 0, 1, 2, 3],
        }
    }

    #[test]
    fn layout_matches_mf_abi_h() {
        let bundle = sample_bundle();
        let bytes = bundle.encode_unsigned().unwrap();
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!(&bytes[0..4], b"MTLG");
        assert_eq!(u32_at(4), 144);
        assert_eq!(&bytes[8..72], &[0u8; 64]);
        assert_eq!(u32_at(72), 0x0001_0000);
        assert_eq!(bytes[76..84], 42u64.to_le_bytes());
        assert_eq!(u32_at(84) as usize, bytes.len());
        assert_eq!(bytes[88..92], [1, 0, 0, 0], "bytecode version and flags");
        assert_eq!(&bytes[92..100], &MF_STDLIB_FINGERPRINT);
        assert_eq!(bytes[100..116], topology_hash(&bundle.config.endpoints)[..]);
        for (at, section) in [
            (116, bundle.config.encode().unwrap()),
            (124, bundle.routes.encode().unwrap()),
            (132, bundle.bytecode),
        ] {
            let (offset, len) = (u32_at(at) as usize, u32_at(at + 4) as usize);
            assert_eq!(offset % 4, 0);
            assert_eq!(bytes[offset..offset + len], section);
        }
        assert_eq!(u32_at(116), 144);
        assert_eq!(u32_at(140), 0);
        let header = LogicHeader::from_bytes(&bytes).unwrap();
        assert_eq!(header.to_bytes(), bytes[..144]);
    }

    #[test]
    fn fingerprint_matches_generated_header() {
        let h = include_str!("../../../shared/mquickjs/generated/mf_stdlib_fingerprint.h");
        assert!(h.contains(&format!("\"{}\"", hex::encode(MF_STDLIB_FINGERPRINT))));
    }

    #[test]
    fn signature_tamper_is_rejected() {
        let key = generate_keypair();
        let bytes = sample_bundle().encode_signed(&key).unwrap();
        verify_bundle(&bytes, &key.verifying_key()).unwrap();

        // Flip one bit anywhere in the signed region (abi_version is rejected even earlier).
        let mut t = bytes.clone();
        t[72] ^= 0x01;
        assert!(verify_bundle(&t, &key.verifying_key()).is_err());
        for pos in [80usize, 90, 100, 150, bytes.len() - 1] {
            let mut t = bytes.clone();
            t[pos] ^= 0x01;
            assert!(
                matches!(
                    verify_bundle(&t, &key.verifying_key()),
                    Err(BundleError::BadSignature)
                ),
                "pos {pos}"
            );
        }
        // Corrupt the signature itself.
        let mut t = bytes.clone();
        t[8] ^= 0x80;
        assert!(verify_bundle(&t, &key.verifying_key()).is_err());
        let other = generate_keypair();
        assert!(matches!(
            verify_bundle(&bytes, &other.verifying_key()),
            Err(BundleError::BadSignature)
        ));
    }

    #[test]
    fn malformed_headers_are_rejected() {
        let bytes = sample_bundle().encode_unsigned().unwrap();
        let verify = |bytes: &[u8]| {
            let key = keypair_from_seed(&[7; 32]).unwrap().verifying_key();
            verify_bundle(bytes, &key).unwrap_err()
        };
        let with = |at: usize, value: u8| {
            let mut t = bytes.clone();
            t[at] = value;
            verify(&t)
        };
        assert!(matches!(verify(&bytes[..100]), BundleError::TooShort(100)));
        assert!(matches!(with(0, b'X'), BundleError::BadMagic(_)));
        assert!(matches!(with(72, 2), BundleError::BadAbiVersion(_)));
        assert!(matches!(with(140, 1), BundleError::ReservedNonZero(1)));
        let long = [&bytes[..], &[0]].concat();
        assert!(matches!(verify(&long), BundleError::LengthMismatch { .. }));
    }

    #[test]
    fn topology_hash_ignores_names_but_not_clusters() {
        let mut a = sample_bundle().config.endpoints;
        let h0 = topology_hash(&a);
        a[0].name = "Renamed".into();
        assert_eq!(topology_hash(&a), h0);
        a[0].cluster_ids.push(8);
        assert_ne!(topology_hash(&a), h0);
    }

    #[test]
    fn oversized_bundle_is_rejected() {
        let mut bundle = sample_bundle();
        bundle.bytecode.resize(MF_LOGIC_PARTITION_SIZE, 0);
        assert!(matches!(
            bundle.encode_unsigned(),
            Err(BundleError::TooLarge(_))
        ));
    }
}
