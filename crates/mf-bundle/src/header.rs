use crate::{BundleError, Result, MF_LOGIC_ABI_VERSION, MF_LOGIC_HEADER_LEN, MF_LOGIC_MAGIC};

/// Rust mirror of the packed 144-byte `mf_logic_header_t` (`mf_abi.h`).
/// `magic` is implicit (always `"MTLG"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogicHeader {
    pub header_len: u32,
    pub signature: [u8; 64],
    pub abi_version: u32,
    pub bundle_seq: u64,
    pub total_len: u32,
    pub mquickjs_bc_version: u16,
    pub flags: u16,
    pub stdlib_fingerprint: [u8; 8],
    pub topology_hash: [u8; 16],
    pub config_offset: u32,
    pub config_len: u32,
    pub routes_offset: u32,
    pub routes_len: u32,
    pub bytecode_offset: u32,
    pub bytecode_len: u32,
    pub reserved: u32,
}

impl Default for LogicHeader {
    fn default() -> Self {
        Self {
            header_len: MF_LOGIC_HEADER_LEN as u32,
            signature: [0; 64],
            abi_version: MF_LOGIC_ABI_VERSION,
            bundle_seq: 0,
            total_len: MF_LOGIC_HEADER_LEN as u32,
            mquickjs_bc_version: 0,
            flags: 0,
            stdlib_fingerprint: [0; 8],
            topology_hash: [0; 16],
            config_offset: 0,
            config_len: 0,
            routes_offset: 0,
            routes_len: 0,
            bytecode_offset: 0,
            bytecode_len: 0,
            reserved: 0,
        }
    }
}

fn u16_at(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

impl LogicHeader {
    pub fn to_bytes(&self) -> [u8; MF_LOGIC_HEADER_LEN] {
        let mut b = [0u8; MF_LOGIC_HEADER_LEN];
        b[0..4].copy_from_slice(&MF_LOGIC_MAGIC);
        b[4..8].copy_from_slice(&self.header_len.to_le_bytes());
        b[8..72].copy_from_slice(&self.signature);
        b[72..76].copy_from_slice(&self.abi_version.to_le_bytes());
        b[76..84].copy_from_slice(&self.bundle_seq.to_le_bytes());
        b[84..88].copy_from_slice(&self.total_len.to_le_bytes());
        b[88..90].copy_from_slice(&self.mquickjs_bc_version.to_le_bytes());
        b[90..92].copy_from_slice(&self.flags.to_le_bytes());
        b[92..100].copy_from_slice(&self.stdlib_fingerprint);
        b[100..116].copy_from_slice(&self.topology_hash);
        b[116..120].copy_from_slice(&self.config_offset.to_le_bytes());
        b[120..124].copy_from_slice(&self.config_len.to_le_bytes());
        b[124..128].copy_from_slice(&self.routes_offset.to_le_bytes());
        b[128..132].copy_from_slice(&self.routes_len.to_le_bytes());
        b[132..136].copy_from_slice(&self.bytecode_offset.to_le_bytes());
        b[136..140].copy_from_slice(&self.bytecode_len.to_le_bytes());
        b[140..144].copy_from_slice(&self.reserved.to_le_bytes());
        b
    }

    /// Parse and validate the fixed header fields (magic, header_len, abi_version, reserved).
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() < MF_LOGIC_HEADER_LEN {
            return Err(BundleError::TooShort(b.len()));
        }
        let magic: [u8; 4] = b[0..4].try_into().unwrap();
        if magic != MF_LOGIC_MAGIC {
            return Err(BundleError::BadMagic(magic));
        }
        let h = Self {
            header_len: u32_at(b, 4),
            signature: b[8..72].try_into().unwrap(),
            abi_version: u32_at(b, 72),
            bundle_seq: u64::from_le_bytes(b[76..84].try_into().unwrap()),
            total_len: u32_at(b, 84),
            mquickjs_bc_version: u16_at(b, 88),
            flags: u16_at(b, 90),
            stdlib_fingerprint: b[92..100].try_into().unwrap(),
            topology_hash: b[100..116].try_into().unwrap(),
            config_offset: u32_at(b, 116),
            config_len: u32_at(b, 120),
            routes_offset: u32_at(b, 124),
            routes_len: u32_at(b, 128),
            bytecode_offset: u32_at(b, 132),
            bytecode_len: u32_at(b, 136),
            reserved: u32_at(b, 140),
        };
        if h.header_len as usize != MF_LOGIC_HEADER_LEN {
            return Err(BundleError::BadHeaderLen(h.header_len));
        }
        if h.abi_version != MF_LOGIC_ABI_VERSION {
            return Err(BundleError::BadAbiVersion(h.abi_version));
        }
        if h.reserved != 0 {
            return Err(BundleError::ReservedNonZero(h.reserved));
        }
        Ok(h)
    }
}
