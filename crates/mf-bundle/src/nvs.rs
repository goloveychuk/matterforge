//! `fctry.bin`, as an ESP-IDF NVS v2 partition image like `nvs_partition_gen.py --version 2` makes.
//!
//! ```text
//! page (4096 B) = header (32 B) | entry-state bitmap (32 B) | 126 entries × 32 B
//! header        = u32 state | u32 seq | u8 version (0xFE = v2) | 19 × 0xFF | u32 crc32([4..28))
//! entry         = u8 ns | u8 type | u8 span | u8 chunk | u32 crc32 | char key[16] | u8 data[8]
//! ```
//!
//! All there is fits the first page, and the others stay erased.

use crate::{BundleError, Result};

/// Size of the `fctry` partition (`DESIGN.md §3`).
const PARTITION_SIZE: usize = 0x6000;
const ENTRY_SIZE: usize = 32;
const ENTRIES_PER_PAGE: usize = 126;

const PAGE_STATE_ACTIVE: u32 = 0xFFFF_FFFE;
const PAGE_VERSION_2: u8 = 0xFE;

const TYPE_U8: u8 = 0x01;
const TYPE_U16: u8 = 0x02;
const TYPE_U32: u8 = 0x04;
const TYPE_SZ: u8 = 0x21;
const TYPE_BLOB_DATA: u8 = 0x42;
const TYPE_BLOB_IDX: u8 = 0x48;

const MAX_PRODUCT_NAME_LEN: usize = 32;

/// What every device reports: the one its attestation certificate is for.
pub const DEFAULT_MATTER_PRODUCT_ID: u16 = 0x8000;

/// Matter Core Spec §5.1.1.6 invalid passcode filter.
pub fn is_valid_matter_passcode(p: u32) -> bool {
    if p == 0 || p > 99_999_998 {
        return false;
    }
    !matches!(
        p,
        11_111_111
            | 22_222_222
            | 33_333_333
            | 44_444_444
            | 55_555_555
            | 66_666_666
            | 77_777_777
            | 88_888_888
            | 99_999_999
            | 12_345_678
            | 87_654_321
    )
}

/// ESP-IDF's `esp_rom_crc32_le(UINT32_MAX, …)`, which is Python's `zlib.crc32(data, 0xFFFFFFFF)`.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut h = crc32fast::Hasher::new_with_initial(0xFFFF_FFFF);
    for p in parts {
        h.update(p);
    }
    h.finalize()
}

fn nvs_err(msg: impl Into<String>) -> BundleError {
    BundleError::Nvs(msg.into())
}

/// The entries of the page, in the one namespace.
#[derive(Default)]
struct Entries(Vec<u8>);

impl Entries {
    /// `data` is padded with 0xFF, `body` goes into the entries after this one.
    fn push(&mut self, (ns, ty, chunk): (u8, u8, u8), key: &str, data: &[u8], body: &[u8]) {
        let span = 1 + body.len().div_ceil(ENTRY_SIZE);
        let mut e = [0xFFu8; ENTRY_SIZE];
        (e[0], e[1], e[2], e[3]) = (ns, ty, span as u8, chunk);
        e[8..24].fill(0);
        e[8..8 + key.len()].copy_from_slice(key.as_bytes());
        e[24..24 + data.len()].copy_from_slice(data);
        let crc = crc32(&[&e[0..4], &e[8..32]]);
        e[4..8].copy_from_slice(&crc.to_le_bytes());

        let end = self.0.len() + span * ENTRY_SIZE;
        self.0.extend(e);
        self.0.extend(body);
        self.0.resize(end, 0xFF);
    }

    fn int(&mut self, ty: u8, key: &str, le_bytes: &[u8]) {
        self.push((1, ty, 0xFF), key, le_bytes, &[]);
    }

    fn with_body(&mut self, ty: u8, chunk: u8, key: &str, body: &[u8]) {
        let mut data = [0xFFu8; 8];
        data[0..2].copy_from_slice(&(body.len() as u16).to_le_bytes());
        data[4..8].copy_from_slice(&crc32(&[body]).to_le_bytes());
        self.push((1, ty, chunk), key, &data, body);
    }

    fn blob(&mut self, key: &str, blob: &[u8]) {
        self.with_body(TYPE_BLOB_DATA, 0, key, blob);
        let mut index = (blob.len() as u32).to_le_bytes().to_vec();
        index.extend([1, 0]); // one chunk, number 0
        self.int(TYPE_BLOB_IDX, key, &index);
    }

    fn into_image(self) -> Result<Vec<u8>> {
        let count = self.0.len() / ENTRY_SIZE;
        if count > ENTRIES_PER_PAGE {
            return Err(nvs_err("the factory data does not fit one page"));
        }
        let mut image = vec![0xFF; 64];
        image[0..4].copy_from_slice(&PAGE_STATE_ACTIVE.to_le_bytes());
        image[4..8].fill(0);
        image[8] = PAGE_VERSION_2;
        let crc = crc32(&[&image[4..28]]);
        image[28..32].copy_from_slice(&crc.to_le_bytes());
        for i in 0..count {
            // Two bits each: empty (0b11) becomes written (0b10)
            image[32 + i / 4] &= !(1 << (i % 4 * 2));
        }
        image.extend(self.0);
        image.resize(PARTITION_SIZE, 0xFF);
        Ok(image)
    }
}

/// The factory data of a device, in the namespace `mf`: the Ed25519 key that its updates are signed with, what Matter calls
/// it, and its pairing code. `fabric`: membership of MatterForge's own fabric (`mf_matter::Provisioned::identity`), which
/// the device takes up once it is paired with another app. That one has a private key.
pub fn generate_fctry_nvs(
    logic_pubkey: &[u8; 32],
    product_id: u16,
    product_name: &str,
    passcode: u32,
    discriminator: u16,
    fabric: Option<&[u8]>,
) -> Result<Vec<u8>> {
    if product_name.trim().is_empty()
        || product_name.len() > MAX_PRODUCT_NAME_LEN
        || product_name.contains('\0')
    {
        return Err(nvs_err(format!(
            "product name {product_name:?} must be 1-{MAX_PRODUCT_NAME_LEN} bytes without NUL"
        )));
    }
    if !is_valid_matter_passcode(passcode) {
        return Err(nvs_err(format!("invalid Matter setup passcode {passcode}")));
    }
    if discriminator > 0x0FFF {
        return Err(nvs_err(format!(
            "discriminator {discriminator} exceeds 12-bit max 4095"
        )));
    }
    let mut entries = Entries::default();
    entries.push((0, TYPE_U8, 0xFF), "mf", &[1], &[]); // the namespace, number 1
    entries.blob("logic_pubkey", logic_pubkey);
    entries.int(TYPE_U16, "product_id", &product_id.to_le_bytes());
    let name = [product_name.as_bytes(), b"\0"].concat();
    entries.with_body(TYPE_SZ, 0xFF, "product_name", &name);
    entries.int(TYPE_U32, "passcode", &passcode.to_le_bytes());
    entries.int(TYPE_U16, "discrim", &discriminator.to_le_bytes());
    if let Some(fabric) = fabric {
        entries.blob("fabric", fabric);
    }
    entries.into_image()
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    const PUBKEY: [u8; 32] = [
        0x4e, 0x53, 0xd1, 0x72, 0xc3, 0x4a, 0xe7, 0x63, 0x55, 0x06, 0x12, 0xd2, 0x33, 0x33, 0xb5,
        0x52, 0xe0, 0xd4, 0x3b, 0xf2, 0x7a, 0x9b, 0x63, 0x50, 0xce, 0x61, 0xb0, 0x10, 0x70, 0x31,
        0xaa, 0xe6,
    ];

    fn fctry(name: &str, fabric: Option<&[u8]>) -> Result<Vec<u8>> {
        generate_fctry_nvs(&PUBKEY, 0x8123, name, 12_345_679, 7, fabric)
    }

    #[test]
    fn crc_matches_zlib_with_ffffffff_seed() {
        // python3 -c "import zlib; print(hex(zlib.crc32(b'123456789', 0xFFFFFFFF)))"
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xd202_d277);
    }

    #[test]
    fn layout_is_esp_idf_nvs_v2() {
        let img = fctry("Lamp", None).unwrap();
        assert_eq!(img.len(), 0x6000);

        // Page 0 header: ACTIVE, seq 0, version 0xFE, reserved 0xFF, CRC over [4..28).
        assert_eq!(&img[0..4], &PAGE_STATE_ACTIVE.to_le_bytes());
        assert_eq!(&img[4..8], &[0, 0, 0, 0]);
        assert_eq!(img[8], 0xFE);
        assert!(img[9..28].iter().all(|&b| b == 0xFF));
        // python3 -c "import zlib; print(hex(zlib.crc32(bytes(4)+b'\xfe'+b'\xff'*19, 0xFFFFFFFF)))"
        assert_eq!(&img[28..32], &0xb9ba_2d84u32.to_le_bytes());

        // 9 WRITTEN entries -> 0b10 pairs.
        assert_eq!(img[32..35], [0b1010_1010, 0b1010_1010, 0b1111_1110]);
        assert!(img[35..64].iter().all(|&b| b == 0xFF));
        // The rest of page 0 and the other pages are erased.
        assert!(img[64 + 9 * 32..].iter().all(|&b| b == 0xFF));

        let entry = |i: usize| &img[64 + i * ENTRY_SIZE..][..ENTRY_SIZE];
        let crc = |body: &[u8]| crc32(&[body]).to_le_bytes();
        let sized = |len: u8, crc: [u8; 4]| [&[len, 0, 0xFF, 0xFF], &crc[..]].concat();
        for (i, head, key, data) in [
            (0, [0, TYPE_U8, 1, 0xFF], "mf", vec![1]),
            (
                1,
                [1, TYPE_BLOB_DATA, 2, 0],
                "logic_pubkey",
                sized(32, crc(&PUBKEY)),
            ),
            (
                3,
                [1, TYPE_BLOB_IDX, 1, 0xFF],
                "logic_pubkey",
                vec![32, 0, 0, 0, 1, 0],
            ),
            (4, [1, TYPE_U16, 1, 0xFF], "product_id", vec![0x23, 0x81]),
            (
                5,
                [1, TYPE_SZ, 2, 0xFF],
                "product_name",
                sized(5, crc(b"Lamp\0")),
            ),
            (
                7,
                [1, TYPE_U32, 1, 0xFF],
                "passcode",
                12_345_679u32.to_le_bytes().to_vec(),
            ),
            (8, [1, TYPE_U16, 1, 0xFF], "discrim", vec![7, 0]),
        ] {
            let e = entry(i);
            assert_eq!(e[0..4], head, "{key}");
            assert_eq!(e[4..8], crc32(&[&e[0..4], &e[8..32]]).to_le_bytes());
            let mut padded_key = key.as_bytes().to_vec();
            padded_key.resize(16, 0);
            assert_eq!(e[8..24], padded_key);
            let mut padded_data = data;
            padded_data.resize(8, 0xFF);
            assert_eq!(e[24..32], padded_data, "{key}");
        }
        assert_eq!(entry(2), PUBKEY);
        assert_eq!(&entry(6)[..6], b"Lamp\0\xFF");
    }

    /// Hashes of images that were read back with a complete NVS parser.
    #[test]
    fn images_are_as_ever() {
        for (fabric, expected) in [
            (
                0,
                "7dd5f54c4e4babc1d65c852620387096015bf1855b0e7913e0d30e6f68feccf1",
            ),
            (
                300,
                "0d44e0ebc85de2ea62a27b3ed4ec0fa57765c0ae0670e9f0009a48b54e994922",
            ),
            // Two certificates of at most 400 bytes, and the keys
            (
                1000,
                "45ae22555c1f377c807fd1fcce5d3bb38a8e193727ae1556f6d689a3a9c4d22c",
            ),
            (
                3648,
                "8a9159906f9461e699cbfe03ba2d443ec3da1db3f62a84dac30216e67adbee76",
            ),
        ] {
            let blob = vec![7; fabric];
            let image = fctry("Lamp", Some(&*blob).filter(|b| !b.is_empty())).unwrap();
            assert_eq!(hex::encode(Sha256::digest(image)), expected, "{fabric}");
        }
        assert!(fctry("Lamp", Some(&[7; 3681])).is_err(), "a second page");
    }

    #[test]
    fn what_the_device_would_not_take_is_refused() {
        let most = "x".repeat(MAX_PRODUCT_NAME_LEN);
        assert!(fctry(&most, Some(&[7; 1000])).is_ok());
        assert!(fctry("Розетка Kitchen", None).is_ok());
        for name in [&*format!("{most}x"), " ", "a\0b"] {
            assert!(fctry(name, None).is_err(), "{name:?}");
        }
        assert!(generate_fctry_nvs(&PUBKEY, 1, "x", 12_345_678, 7, None).is_err());
        assert!(generate_fctry_nvs(&PUBKEY, 1, "x", 12_345_679, 4096, None).is_err());
    }
}
