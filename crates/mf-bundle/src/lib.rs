//! `logic.lbc` packer / unpacker and Ed25519 signer / verifier.
//!
//! Implements the locked binary contract from `DESIGN.md §2.2` and
//! `shared/include/mf_abi.h` (`mf_logic_header_t`, Section 1 `config`,
//! Section 2 `routes`, Section 3 canonical `base_addr == 0` mquickjs bytecode).
//!
//! Also home to the other byte-exact OTA / provisioning formats:
//! * [`ota_envelope`] — signed `MFFW` / `MFOT` envelopes (128-byte `mf_ota_header_t`),
//! * [`matter_ota`] — CSA Matter `.ota` image files (`0x1BEEF11E`),
//! * [`delta`] — `MFD1`, an envelope as the difference to the firmware a device runs,
//! * [`nvs`] — ESP-IDF NVS v2 partition images (the `fctry.bin` verify-key partition).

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
pub use matter_ota::{
    is_matter_ota, pack_matter_ota, parse_matter_ota, MatterOtaFile, MatterOtaHeader,
    MatterOtaOptions, MATTER_OTA_MAGIC,
};
pub use nvs::{
    generate_fctry_nvs, generate_fctry_nvs_with_commissioning, is_valid_matter_passcode, parse_nvs,
    NvsEntry, NvsImage, NvsValue, DEFAULT_MATTER_DISCRIMINATOR, DEFAULT_MATTER_PASSCODE,
    DEFAULT_MATTER_PRODUCT_ID,
};
pub use ota_envelope::{
    chip_id_for_name, chip_name_for_id, decode_envelope, detect_payload, product_id_for_name,
    sign_envelope, verify_envelope, DecodedEnvelope, OtaEnvelope, OtaHeader, OtaKind, PayloadKind,
    MF_OTA_HEADER_LEN,
};
pub use sections::{
    AcDimmerCfg, BusConfig, BusKind, ConfigSection, EndpointConfig, RouteEntry, RoutesSection,
    SourceKind, UartCfg,
};
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub use sign::generate_keypair;
pub use sign::{
    keypair_from_seed, load_signing_key, parse_signing_key, parse_verifying_key, sign_bundle,
    signing_key_to_hex, verify_bundle, verifying_key_hex, SigningKey, VerifyingKey,
};

use sha2::{Digest, Sha256};

/// `'M','T','L','G'` (`MF_LOGIC_MAGIC == 0x474C544D` little-endian).
pub const MF_LOGIC_MAGIC: [u8; 4] = *b"MTLG";
pub const MF_LOGIC_MAGIC_U32: u32 = 0x474C_544D;
pub const MF_LOGIC_ABI_VERSION: u32 = 0x0001_0000;
pub const MF_LOGIC_HEADER_LEN: usize = 144;
/// The Ed25519 signature covers `[MF_LOGIC_SIGNED_OFF .. total_len)`.
pub const MF_LOGIC_SIGNED_OFF: usize = 72;
pub const MF_LOGIC_FLAG_BRIDGE: u16 = 1 << 0;
/// Each `logic_a` / `logic_b` partition is 64 KiB.
pub const MF_LOGIC_PARTITION_SIZE: usize = 0x1_0000;

/// `JS_BYTECODE_MAGIC` from `mquickjs.h`.
pub const JS_BYTECODE_MAGIC: u16 = 0xacfb;
/// `JS_BYTECODE_VERSION_32` — version emitted by `JS_PrepareBytecode64to32()`.
pub const JS_BYTECODE_VERSION_32: u16 = 0x0001;

/// Canonical hex fingerprint, read at compile time from the very file the
/// firmware build consumes, so the CLI and firmware can never drift.
pub const MF_STDLIB_FINGERPRINT_HEX: &str =
    include_str!("../../../shared/mquickjs/generated/mf_stdlib_fingerprint.txt");

/// `MF_STDLIB_FINGERPRINT_BYTES` parsed at compile time.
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
    #[error("section `{0}` [{1}..{2}) lies outside the bundle")]
    SectionOutOfBounds(&'static str, u32, u32),
    #[error("reserved field must be 0, got {0:#x}")]
    ReservedNonZero(u32),
    #[error("malformed {0} section: {1}")]
    Malformed(&'static str, String),
    #[error("Ed25519 signature verification failed")]
    BadSignature,
    #[error("invalid key: {0}")]
    BadKey(String),
    #[error(
        "stdlib fingerprint mismatch: bundle has {bundle}, toolchain expects {expected} \
         (rebuild logic.lbc with a matching matterforge release)"
    )]
    FingerprintMismatch { bundle: String, expected: String },
    #[error(
        "mquickjs bytecode version mismatch: bundle has {bundle:#06x}, expected {expected:#06x}"
    )]
    BytecodeVersionMismatch { bundle: u16, expected: u16 },
    #[error("bytecode section does not start with JS_BYTECODE_MAGIC 0xacfb")]
    BadBytecodeMagic,
    #[error("bundle is {0} bytes, which exceeds the 64 KiB logic partition")]
    TooLarge(usize),
    #[error("bad OTA envelope magic {0:02x?}, expected \"MFFW\" or \"MFOT\"")]
    BadOtaMagic([u8; 4]),
    #[error("malformed OTA envelope: {0}")]
    Envelope(String),
    #[error("malformed Matter OTA image: {0}")]
    MatterOta(String),
    #[error("Matter OTA payload digest mismatch: header has {header}, payload hashes to {actual}")]
    DigestMismatch { header: String, actual: String },
    #[error("NVS: {0}")]
    Nvs(String),
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = BundleError> = std::result::Result<T, E>;

/// Everything needed to pack a `logic.lbc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicBundle {
    pub bundle_seq: u64,
    pub mquickjs_bc_version: u16,
    pub flags: u16,
    pub stdlib_fingerprint: [u8; 8],
    pub topology_hash: [u8; 16],
    pub config: ConfigSection,
    pub routes: RoutesSection,
    /// Canonical `base_addr == 0` 32-bit mquickjs bytecode (`JSBytecodeHeader32` + heap image).
    pub bytecode: Vec<u8>,
}

/// A parsed `logic.lbc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedBundle {
    pub header: LogicHeader,
    pub bundle: LogicBundle,
}

const fn align4(v: usize) -> usize {
    (v + 3) & !3
}

impl LogicBundle {
    /// New bundle using the canonical toolchain fingerprint, `JS_BYTECODE_VERSION_32`
    /// and the topology hash derived from `config`.
    pub fn new(
        bundle_seq: u64,
        bridge: bool,
        config: ConfigSection,
        routes: RoutesSection,
        bytecode: Vec<u8>,
    ) -> Self {
        let topology_hash = topology_hash(&config.endpoints);
        Self {
            bundle_seq,
            mquickjs_bc_version: JS_BYTECODE_VERSION_32,
            flags: if bridge { MF_LOGIC_FLAG_BRIDGE } else { 0 },
            stdlib_fingerprint: MF_STDLIB_FINGERPRINT,
            topology_hash,
            config,
            routes,
            bytecode,
        }
    }

    /// Serialize with an all-zero signature. Sections are 4-byte aligned
    /// (padding is zero and covered by the signature).
    pub fn encode_unsigned(&self) -> Result<Vec<u8>> {
        let config = self.config.encode()?;
        let routes = self.routes.encode()?;

        let config_offset = MF_LOGIC_HEADER_LEN;
        let routes_offset = align4(config_offset + config.len());
        let bytecode_offset = align4(routes_offset + routes.len());
        let total_len = bytecode_offset + self.bytecode.len();
        let to_u32 = |v: usize| u32::try_from(v).map_err(|_| BundleError::TooLarge(total_len));

        let header = LogicHeader {
            header_len: MF_LOGIC_HEADER_LEN as u32,
            signature: [0u8; 64],
            abi_version: MF_LOGIC_ABI_VERSION,
            bundle_seq: self.bundle_seq,
            total_len: to_u32(total_len)?,
            mquickjs_bc_version: self.mquickjs_bc_version,
            flags: self.flags,
            stdlib_fingerprint: self.stdlib_fingerprint,
            topology_hash: self.topology_hash,
            config_offset: to_u32(config_offset)?,
            config_len: to_u32(config.len())?,
            routes_offset: to_u32(routes_offset)?,
            routes_len: to_u32(routes.len())?,
            bytecode_offset: to_u32(bytecode_offset)?,
            bytecode_len: to_u32(self.bytecode.len())?,
            reserved: 0,
        };

        let mut out = vec![0u8; total_len];
        out[..MF_LOGIC_HEADER_LEN].copy_from_slice(&header.to_bytes());
        out[config_offset..config_offset + config.len()].copy_from_slice(&config);
        out[routes_offset..routes_offset + routes.len()].copy_from_slice(&routes);
        out[bytecode_offset..].copy_from_slice(&self.bytecode);
        Ok(out)
    }

    /// Serialize and sign. Fails if the result does not fit a 64 KiB logic slot.
    pub fn encode_signed(&self, key: &SigningKey) -> Result<Vec<u8>> {
        let mut out = self.encode_unsigned()?;
        if out.len() > MF_LOGIC_PARTITION_SIZE {
            return Err(BundleError::TooLarge(out.len()));
        }
        sign_bundle(&mut out, key)?;
        Ok(out)
    }

    pub fn bridge_enabled(&self) -> bool {
        self.flags & MF_LOGIC_FLAG_BRIDGE != 0
    }
}

/// Parse and structurally validate a `logic.lbc` (does NOT check the signature
/// or toolchain compatibility; see [`verify_bundle`] and [`check_compat`]).
pub fn decode_bundle(bytes: &[u8]) -> Result<DecodedBundle> {
    let header = LogicHeader::from_bytes(bytes)?;
    if header.total_len as usize != bytes.len() {
        return Err(BundleError::LengthMismatch {
            header: header.total_len,
            actual: bytes.len(),
        });
    }
    let section = |name: &'static str, off: u32, len: u32| -> Result<&[u8]> {
        let end =
            off.checked_add(len)
                .ok_or(BundleError::SectionOutOfBounds(name, off, u32::MAX))?;
        if (off as usize) < MF_LOGIC_HEADER_LEN || end as usize > bytes.len() {
            return Err(BundleError::SectionOutOfBounds(name, off, end));
        }
        Ok(&bytes[off as usize..end as usize])
    };
    let config =
        ConfigSection::decode(section("config", header.config_offset, header.config_len)?)?;
    let routes =
        RoutesSection::decode(section("routes", header.routes_offset, header.routes_len)?)?;
    let bytecode = section("bytecode", header.bytecode_offset, header.bytecode_len)?.to_vec();
    Ok(DecodedBundle {
        bundle: LogicBundle {
            bundle_seq: header.bundle_seq,
            mquickjs_bc_version: header.mquickjs_bc_version,
            flags: header.flags,
            stdlib_fingerprint: header.stdlib_fingerprint,
            topology_hash: header.topology_hash,
            config,
            routes,
            bytecode,
        },
        header,
    })
}

/// Verify that a bundle was produced by a toolchain compatible with the
/// canonical stdlib (`mf_stdlib_fingerprint.txt`) and the 32-bit bytecode format.
pub fn check_compat(header: &LogicHeader, bytecode: &[u8]) -> Result<()> {
    if header.stdlib_fingerprint != MF_STDLIB_FINGERPRINT {
        return Err(BundleError::FingerprintMismatch {
            bundle: hex::encode(header.stdlib_fingerprint),
            expected: hex::encode(MF_STDLIB_FINGERPRINT),
        });
    }
    if header.mquickjs_bc_version != JS_BYTECODE_VERSION_32 {
        return Err(BundleError::BytecodeVersionMismatch {
            bundle: header.mquickjs_bc_version,
            expected: JS_BYTECODE_VERSION_32,
        });
    }
    if bytecode.len() < 2 || u16::from_le_bytes([bytecode[0], bytecode[1]]) != JS_BYTECODE_MAGIC {
        return Err(BundleError::BadBytecodeMagic);
    }
    Ok(())
}

/// `SHA-256[0..16]` over the canonical Matter topology: for every endpoint
/// (sorted by `local_id`): `u16 local_id, u16 device_type_id, u8 slug_len,
/// slug, u8 cluster_count, u32 cluster_ids (sorted)`, all little-endian.
/// Display names are deliberately excluded so renaming does not change topology.
pub fn topology_hash(endpoints: &[EndpointConfig]) -> [u8; 16] {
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

    fn sample_bytecode() -> Vec<u8> {
        // JSBytecodeHeader32 { magic, version, base_addr = 0, unique_strings, main_func } + payload
        let mut bc = Vec::new();
        bc.extend_from_slice(&JS_BYTECODE_MAGIC.to_le_bytes());
        bc.extend_from_slice(&JS_BYTECODE_VERSION_32.to_le_bytes());
        bc.extend_from_slice(&0u32.to_le_bytes());
        bc.extend_from_slice(&0x10u32.to_le_bytes());
        bc.extend_from_slice(&0x20u32.to_le_bytes());
        bc.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef, 1, 2, 3]);
        bc
    }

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
                BusConfig::gpio_out(3, 8, false, false, false),
            ],
        };
        let routes = RoutesSection {
            routes: vec![
                RouteEntry {
                    source_id: 2,
                    source_kind: SourceKind::GpioClick,
                    cluster: 0,
                    handler_id: 1,
                    param: 0,
                },
                RouteEntry {
                    source_id: 1,
                    source_kind: SourceKind::DriverPoll,
                    cluster: 0,
                    handler_id: 2,
                    param: 30,
                },
            ],
        };
        LogicBundle::new(42, true, config, routes, sample_bytecode())
    }

    #[test]
    fn header_is_144_bytes() {
        assert_eq!(MF_LOGIC_HEADER_LEN, 144);
        let h = LogicHeader::default();
        assert_eq!(h.to_bytes().len(), 144);
        assert_eq!(std::mem::size_of_val(&h.to_bytes()), 144);
    }

    #[test]
    fn header_field_offsets_match_mf_abi_h() {
        let bytes = sample_bundle().encode_unsigned().unwrap();
        assert_eq!(&bytes[0..4], b"MTLG");
        assert_eq!(
            u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            MF_LOGIC_MAGIC_U32
        );
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 144);
        assert_eq!(&bytes[8..72], &[0u8; 64]);
        assert_eq!(
            u32::from_le_bytes(bytes[72..76].try_into().unwrap()),
            MF_LOGIC_ABI_VERSION
        );
        assert_eq!(u64::from_le_bytes(bytes[76..84].try_into().unwrap()), 42);
        assert_eq!(
            u32::from_le_bytes(bytes[84..88].try_into().unwrap()) as usize,
            bytes.len()
        );
        assert_eq!(
            u16::from_le_bytes(bytes[88..90].try_into().unwrap()),
            JS_BYTECODE_VERSION_32
        );
        assert_eq!(
            u16::from_le_bytes(bytes[90..92].try_into().unwrap()),
            MF_LOGIC_FLAG_BRIDGE
        );
        assert_eq!(&bytes[92..100], &MF_STDLIB_FINGERPRINT);
        assert_eq!(u32::from_le_bytes(bytes[116..120].try_into().unwrap()), 144);
        let bc_off = u32::from_le_bytes(bytes[132..136].try_into().unwrap()) as usize;
        let bc_len = u32::from_le_bytes(bytes[136..140].try_into().unwrap()) as usize;
        assert_eq!(bc_off % 4, 0);
        assert_eq!(bc_off + bc_len, bytes.len());
        assert_eq!(&bytes[bc_off..bc_off + 2], &[0xfb, 0xac]);
        assert_eq!(&bytes[140..144], &[0u8; 4]);
    }

    #[test]
    fn fingerprint_matches_generated_header() {
        let h = include_str!("../../../shared/mquickjs/generated/mf_stdlib_fingerprint.h");
        assert!(h.contains(&format!("\"{}\"", hex::encode(MF_STDLIB_FINGERPRINT))));
        assert_eq!(
            MF_STDLIB_FINGERPRINT_HEX.trim(),
            hex::encode(MF_STDLIB_FINGERPRINT)
        );
    }

    #[test]
    fn round_trip_encode_decode() {
        let bundle = sample_bundle();
        let key = generate_keypair();
        let bytes = bundle.encode_signed(&key).unwrap();
        let decoded = decode_bundle(&bytes).unwrap();
        assert_eq!(decoded.bundle, bundle);
        assert_eq!(decoded.header.to_bytes().as_slice(), &bytes[..144]);
        verify_bundle(&bytes, &key.verifying_key()).unwrap();
        check_compat(&decoded.header, &decoded.bundle.bytecode).unwrap();
        // Re-encoding is byte-identical (deterministic Ed25519 + layout).
        assert_eq!(bundle.encode_signed(&key).unwrap(), bytes);
    }

    #[test]
    fn config_section_layout_is_byte_exact() {
        let cfg = ConfigSection {
            endpoints: vec![EndpointConfig {
                local_id: 1,
                device_type_id: 0x0100,
                slug: "a".into(),
                name: "Bc".into(),
                cluster_ids: vec![6, 8],
            }],
            buses: vec![BusConfig::gpio_out(3, 8, true, false, false)],
        };
        let expected: Vec<u8> = vec![
            1, 0, 1, 0, // endpoint_count, bus_count
            1, 0, 0x00, 0x01, // local_id, device_type_id
            1, b'a', // slug
            2, b'B', b'c', // name
            2, 6, 0, 0, 0, 8, 0, 0, 0, // clusters
            3, 2, 4, 8, 1, 0, 0, // bus: id, kind, cfg_len, mf_cfg_gpio_out_t
        ];
        assert_eq!(cfg.encode().unwrap(), expected);
        assert_eq!(ConfigSection::decode(&expected).unwrap(), cfg);
    }

    #[test]
    fn bus_cfg_blobs_match_mf_hal_h_sizes() {
        let buses = [
            BusConfig::gpio_in(1, 9, 1, true, 30),
            BusConfig::gpio_out(2, 8, false, false, false),
            BusConfig::i2c(3, 6, 7, 400_000, 150),
            BusConfig::pwm(4, 5, 0, 0, 13, 5_000, false, 0),
            BusConfig::adc(5, 2, 4),
            BusConfig::uart(
                6,
                UartCfg {
                    port: 1,
                    tx: 16,
                    rx: 17,
                    de_re: 0xFF,
                    baud: 9600,
                    data_bits: 8,
                    parity: 0,
                    stop_bits: 1,
                    frame_gap_ms: 0,
                    rx_buf: 0,
                },
            ),
            BusConfig::rmt_tx(7, 4, 38_000, 33),
            BusConfig::rmt_led(8, 21, 0, 60),
            BusConfig::ac_dimmer(9, sample_dimmer()),
        ];
        for b in &buses {
            assert_eq!(b.cfg.len(), b.kind.cfg_len(), "{:?}", b.kind);
            assert!(!b.describe().contains("cfg="), "{}", b.describe());
        }
        assert_eq!(
            buses[2].cfg,
            vec![6, 7, 0xFF, 0, 0x80, 0x1A, 0x06, 0x00, 150, 0, 0, 0]
        );
        assert_eq!(buses[7].cfg, vec![21, 0, 60, 0]);
        let cfg = ConfigSection {
            endpoints: vec![],
            buses: buses.to_vec(),
        };
        assert_eq!(ConfigSection::decode(&cfg.encode().unwrap()).unwrap(), cfg);
    }

    fn sample_dimmer() -> AcDimmerCfg {
        AcDimmerCfg {
            gate_pin: 18,
            zc_pin: 19,
            zc_pull: 1,
            inverted: true,
            link_ep: 0x0102,
            min_power: 0x1234,
            max_power: 0xF332,
            ramp_ms: 400,
            zc_offset_us: -100,
            boost_ms: 300,
            boost_power: 0x4CCD,
        }
    }

    /// Byte for byte `mf_cfg_ac_dimmer_t` and `mf_cfg_pwm_t` of mf_hal.h.
    #[test]
    fn linked_light_blobs_are_byte_exact() {
        let dimmer = BusConfig::ac_dimmer(1, sample_dimmer());
        assert_eq!(dimmer.kind as u8, 9);
        #[rustfmt::skip]
        assert_eq!(
            dimmer.cfg,
            [
                18, 19, 1, 1, // gate_pin, zc_pin, zc_pull, inverted
                0x02, 0x01, // link_ep
                0x34, 0x12, // min_power
                0x32, 0xF3, // max_power
                0x90, 0x01, // ramp_ms
                0x9C, 0xFF, // zc_offset_us
                0x2C, 0x01, // boost_ms
                0xCD, 0x4C, // boost_power
            ]
        );
        assert_eq!(
            dimmer.describe(),
            "ac_dimmer gate=18 zero_cross=19 pull=up inverted=true power=7.1..95.0% ramp=400ms offset=-100us \
             boost=300ms@30.0% linked to endpoint 258"
        );
        assert_eq!(
            BusConfig::pwm(1, 5, 2, 1, 13, 5_000, true, 0x0102).cfg,
            [5, 2, 1, 13, 0x88, 0x13, 0, 0, 1, 0x02, 0x01]
        );
    }

    #[test]
    fn pwm_blobs_without_link_ep_still_decode() {
        let section = [
            0, 0, 1, 0, // no endpoints, one bus
            4, 4, 9, 5, 2, 1, 13, 0x88, 0x13, 0, 0, 1, // 9-byte pwm struct
        ];
        let decoded = ConfigSection::decode(&section).unwrap();
        assert_eq!(
            decoded.buses[0].describe(),
            "pwm pin=5 channel=2 timer=1 res=13bit freq=5000Hz inverted=true"
        );
        assert_eq!(decoded.encode().unwrap(), section);
        let newer = BusConfig {
            cfg: vec![0; 12],
            ..decoded.buses[0].clone()
        };
        assert!(newer.describe().starts_with("pwm cfg=["));
    }

    #[test]
    fn route_entries_are_8_bytes() {
        let routes = RoutesSection {
            routes: vec![RouteEntry {
                source_id: 0x0102,
                source_kind: SourceKind::MatterAttr,
                cluster: 7,
                handler_id: 0x0304,
                param: 0x0506,
            }],
        };
        let bytes = routes.encode().unwrap();
        assert_eq!(bytes, [1, 0, 0x02, 0x01, 2, 7, 0x04, 0x03, 0x06, 0x05]);
        assert_eq!(RoutesSection::decode(&bytes).unwrap(), routes);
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
        // Wrong key.
        let other = generate_keypair();
        assert!(matches!(
            verify_bundle(&bytes, &other.verifying_key()),
            Err(BundleError::BadSignature)
        ));
        // Truncation.
        assert!(verify_bundle(&bytes[..bytes.len() - 1], &key.verifying_key()).is_err());
    }

    #[test]
    fn fingerprint_mismatch_is_detected() {
        let mut bundle = sample_bundle();
        bundle.stdlib_fingerprint[0] ^= 0xff;
        let key = generate_keypair();
        let bytes = bundle.encode_signed(&key).unwrap();
        // Signature is fine (it was signed with the wrong fingerprint) …
        verify_bundle(&bytes, &key.verifying_key()).unwrap();
        // … but compatibility checking catches the drift.
        let decoded = decode_bundle(&bytes).unwrap();
        let err = check_compat(&decoded.header, &decoded.bundle.bytecode).unwrap_err();
        assert!(
            matches!(err, BundleError::FingerprintMismatch { .. }),
            "{err}"
        );

        let mut bundle = sample_bundle();
        bundle.mquickjs_bc_version = 0x8001;
        let decoded = decode_bundle(&bundle.encode_unsigned().unwrap()).unwrap();
        assert!(matches!(
            check_compat(&decoded.header, &decoded.bundle.bytecode),
            Err(BundleError::BytecodeVersionMismatch { .. })
        ));
    }

    #[test]
    fn decode_rejects_malformed_headers() {
        let bytes = sample_bundle().encode_unsigned().unwrap();
        assert!(matches!(
            decode_bundle(&bytes[..100]),
            Err(BundleError::TooShort(100))
        ));
        let mut t = bytes.clone();
        t[0] = b'X';
        assert!(matches!(decode_bundle(&t), Err(BundleError::BadMagic(_))));
        let mut t = bytes.clone();
        t[72] = 2;
        assert!(matches!(
            decode_bundle(&t),
            Err(BundleError::BadAbiVersion(_))
        ));
        let mut t = bytes.clone();
        t.push(0);
        assert!(matches!(
            decode_bundle(&t),
            Err(BundleError::LengthMismatch { .. })
        ));
        let mut t = bytes.clone();
        t[140] = 1;
        assert!(matches!(
            decode_bundle(&t),
            Err(BundleError::ReservedNonZero(1))
        ));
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
            bundle.encode_signed(&generate_keypair()),
            Err(BundleError::TooLarge(_))
        ));
    }
}
