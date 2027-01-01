//! ESP-IDF NVS v2 partition images (`nvs_partition_gen.py --version 2`), used for `fctry.bin`.
//!
//! ```text
//! page (4096 B) = header (32 B) | entry-state bitmap (32 B) | 126 entries × 32 B
//! header        = u32 state | u32 seq | u8 version (0xFE = v2) | 19 × 0xFF | u32 crc32([4..28))
//! entry         = u8 ns | u8 type | u8 span | u8 chunk | u32 crc32 | char key[16] | u8 data[8]
//! ```
//!
//! All CRCs are ESP-IDF's `esp_rom_crc32_le(UINT32_MAX, …)`, i.e. Python's
//! `zlib.crc32(data, 0xFFFFFFFF)` — [`crc32fast::Hasher::new_with_initial`]`(0xFFFFFFFF)`.

use crate::{BundleError, Result};

pub const NVS_PAGE_SIZE: usize = 4096;
pub const NVS_ENTRY_SIZE: usize = 32;
pub const NVS_ENTRIES_PER_PAGE: usize = 126;
pub const NVS_KEY_MAX_LEN: usize = 15;
/// Longest string value (including its NUL) a v2 page can hold.
pub const NVS_MAX_STRING_LEN: usize = 4000;
/// First entry byte offset inside a page (after header + bitmap).
const ENTRIES_OFFSET: usize = 64;
const BITMAP_OFFSET: usize = 32;

pub const PAGE_STATE_EMPTY: u32 = 0xFFFF_FFFF;
pub const PAGE_STATE_ACTIVE: u32 = 0xFFFF_FFFE;
pub const PAGE_STATE_FULL: u32 = 0xFFFF_FFFC;
pub const PAGE_VERSION_2: u8 = 0xFE;

pub const TYPE_U8: u8 = 0x01;
pub const TYPE_I8: u8 = 0x11;
pub const TYPE_U16: u8 = 0x02;
pub const TYPE_I16: u8 = 0x12;
pub const TYPE_U32: u8 = 0x04;
pub const TYPE_I32: u8 = 0x14;
pub const TYPE_U64: u8 = 0x08;
pub const TYPE_I64: u8 = 0x18;
pub const TYPE_SZ: u8 = 0x21;
pub const TYPE_BLOB_DATA: u8 = 0x42;
pub const TYPE_BLOB_IDX: u8 = 0x48;

const ENTRY_STATE_EMPTY: u8 = 0b11;
const ENTRY_STATE_WRITTEN: u8 = 0b10;
const ENTRY_STATE_ERASED: u8 = 0b00;

/// Size of the `fctry` partition (`DESIGN.md §3`, 6 pages).
pub const FCTRY_PARTITION_SIZE: usize = 0x6000;
pub const FCTRY_NAMESPACE: &str = "mf";
pub const FCTRY_KEY_LOGIC_PUBKEY: &str = "logic_pubkey";
pub const FCTRY_KEY_PRODUCT_ID: &str = "product_id";
pub const FCTRY_KEY_PASSCODE: &str = "passcode";
pub const FCTRY_KEY_DISCRIMINATOR: &str = "discrim";
/// Membership of MatterForge's own fabric (`mf_matter::Provisioned::identity`), with a private key.
pub const FCTRY_KEY_FABRIC: &str = "fabric";
/// Matter BasicInformation ProductName (string, at most [`MAX_PRODUCT_NAME_LEN`] bytes).
pub const FCTRY_KEY_PRODUCT_NAME: &str = "product_name";
pub const MAX_PRODUCT_NAME_LEN: usize = 32;

pub const DEFAULT_MATTER_PASSCODE: u32 = 20_202_021;
pub const DEFAULT_MATTER_DISCRIMINATOR: u16 = 3840;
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

/// ESP-IDF NVS CRC: `esp_rom_crc32_le(UINT32_MAX, …)` over the concatenated parts.
pub fn nvs_crc32(parts: &[&[u8]]) -> u32 {
    let mut h = crc32fast::Hasher::new_with_initial(0xFFFF_FFFF);
    for p in parts {
        h.update(p);
    }
    h.finalize()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NvsValue {
    U8(u8),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    I32(i32),
    U64(u64),
    I64(i64),
    /// NUL-terminated string (`nvs_set_str`).
    Str(String),
    /// `nvs_set_blob` (v2: `BLOB_DATA` chunks + `BLOB_IDX`).
    Blob(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvsEntry {
    pub namespace: String,
    pub key: String,
    pub value: NvsValue,
}

fn nvs_err(msg: impl Into<String>) -> BundleError {
    BundleError::Nvs(msg.into())
}

struct Page {
    buf: Vec<u8>,
    next_entry: usize,
}

impl Page {
    fn new(seq: u32) -> Self {
        let mut buf = vec![0xFF; NVS_PAGE_SIZE];
        buf[0..4].copy_from_slice(&PAGE_STATE_ACTIVE.to_le_bytes());
        buf[4..8].copy_from_slice(&seq.to_le_bytes());
        buf[8] = PAGE_VERSION_2;
        let crc = nvs_crc32(&[&buf[4..28]]);
        buf[28..32].copy_from_slice(&crc.to_le_bytes());
        Self { buf, next_entry: 0 }
    }

    fn free(&self) -> usize {
        NVS_ENTRIES_PER_PAGE - self.next_entry
    }

    /// Write `entries` consecutive 32-byte entries, marking each WRITTEN in the bitmap.
    fn write(&mut self, entries: &[u8]) {
        debug_assert_eq!(entries.len() % NVS_ENTRY_SIZE, 0);
        let n = entries.len() / NVS_ENTRY_SIZE;
        debug_assert!(n <= self.free());
        let off = ENTRIES_OFFSET + self.next_entry * NVS_ENTRY_SIZE;
        self.buf[off..off + entries.len()].copy_from_slice(entries);
        for i in self.next_entry..self.next_entry + n {
            let bit = i * 2;
            // EMPTY (0b11) -> WRITTEN (0b10): clear the low bit of the pair.
            self.buf[BITMAP_OFFSET + bit / 8] &= !(1u8 << (bit % 8));
        }
        self.next_entry += n;
    }
}

fn entry_header(ns: u8, ty: u8, span: u8, chunk: u8, key: &str, data: [u8; 8]) -> [u8; 32] {
    let mut e = [0xFFu8; 32];
    e[0] = ns;
    e[1] = ty;
    e[2] = span;
    e[3] = chunk;
    e[8..24].fill(0);
    e[8..8 + key.len()].copy_from_slice(key.as_bytes());
    e[24..32].copy_from_slice(&data);
    let crc = nvs_crc32(&[&e[0..4], &e[8..32]]);
    e[4..8].copy_from_slice(&crc.to_le_bytes());
    e
}

fn varlen_data(size: usize, crc: u32) -> [u8; 8] {
    let mut d = [0xFFu8; 8];
    d[0..2].copy_from_slice(&(size as u16).to_le_bytes());
    d[4..8].copy_from_slice(&crc.to_le_bytes());
    d
}

fn padded(data: &[u8]) -> Vec<u8> {
    let mut v = data.to_vec();
    v.resize(data.len().div_ceil(NVS_ENTRY_SIZE) * NVS_ENTRY_SIZE, 0xFF);
    v
}

/// Builder for an NVS v2 partition image (same entry layout and page order as
/// `nvs_partition_gen.py generate --version 2`).
pub struct NvsImage {
    size: usize,
    pages: Vec<Page>,
    namespaces: Vec<String>,
    current_ns: Option<u8>,
}

impl NvsImage {
    /// `size` must be a multiple of 4096 with at least 3 pages (one stays empty for NVS GC).
    pub fn new(size: usize) -> Result<Self> {
        if size % NVS_PAGE_SIZE != 0 || size < 3 * NVS_PAGE_SIZE {
            return Err(nvs_err(format!(
                "partition size {size:#x} must be a multiple of 4096 and at least 0x3000"
            )));
        }
        Ok(Self {
            size,
            pages: vec![Page::new(0)],
            namespaces: Vec::new(),
            current_ns: None,
        })
    }

    fn max_pages(&self) -> usize {
        self.size / NVS_PAGE_SIZE - 1
    }

    /// Ensure the current page has `n` free entries, starting a new page if needed.
    fn reserve(&mut self, n: usize) -> Result<&mut Page> {
        if self.pages.last().unwrap().free() < n {
            if self.pages.len() >= self.max_pages() {
                return Err(nvs_err(format!(
                    "data does not fit the {:#x}-byte partition (one page is reserved)",
                    self.size
                )));
            }
            let last = self.pages.last_mut().unwrap();
            last.buf[0..4].copy_from_slice(&PAGE_STATE_FULL.to_le_bytes());
            let seq = self.pages.len() as u32;
            self.pages.push(Page::new(seq));
        }
        Ok(self.pages.last_mut().unwrap())
    }

    fn check_key(key: &str) -> Result<()> {
        if key.is_empty() || key.len() > NVS_KEY_MAX_LEN || key.as_bytes().contains(&0) {
            return Err(nvs_err(format!(
                "key `{key}` must be 1..={NVS_KEY_MAX_LEN} bytes without NUL"
            )));
        }
        Ok(())
    }

    /// Open (creating if needed) a namespace; subsequent [`set`](Self::set)s go into it.
    pub fn namespace(&mut self, name: &str) -> Result<&mut Self> {
        Self::check_key(name)?;
        if let Some(i) = self.namespaces.iter().position(|n| n == name) {
            self.current_ns = Some(i as u8 + 1);
            return Ok(self);
        }
        if self.namespaces.len() >= 254 {
            return Err(nvs_err("too many namespaces"));
        }
        self.namespaces.push(name.to_string());
        let idx = self.namespaces.len() as u8;
        let mut data = [0xFFu8; 8];
        data[0] = idx;
        let e = entry_header(0, TYPE_U8, 1, 0xFF, name, data);
        self.reserve(1)?.write(&e);
        self.current_ns = Some(idx);
        Ok(self)
    }

    pub fn set(&mut self, key: &str, value: NvsValue) -> Result<&mut Self> {
        Self::check_key(key)?;
        let ns = self
            .current_ns
            .ok_or_else(|| nvs_err("call namespace() before set()"))?;
        let prim = |ty: u8, bytes: &[u8]| {
            let mut d = [0xFFu8; 8];
            d[..bytes.len()].copy_from_slice(bytes);
            entry_header(ns, ty, 1, 0xFF, key, d)
        };
        let entry = match &value {
            NvsValue::U8(v) => Some(prim(TYPE_U8, &v.to_le_bytes())),
            NvsValue::I8(v) => Some(prim(TYPE_I8, &v.to_le_bytes())),
            NvsValue::U16(v) => Some(prim(TYPE_U16, &v.to_le_bytes())),
            NvsValue::I16(v) => Some(prim(TYPE_I16, &v.to_le_bytes())),
            NvsValue::U32(v) => Some(prim(TYPE_U32, &v.to_le_bytes())),
            NvsValue::I32(v) => Some(prim(TYPE_I32, &v.to_le_bytes())),
            NvsValue::U64(v) => Some(prim(TYPE_U64, &v.to_le_bytes())),
            NvsValue::I64(v) => Some(prim(TYPE_I64, &v.to_le_bytes())),
            NvsValue::Str(_) | NvsValue::Blob(_) => None,
        };
        if let Some(e) = entry {
            self.reserve(1)?.write(&e);
            return Ok(self);
        }
        match value {
            NvsValue::Str(s) => {
                let mut data = s.into_bytes();
                if data.contains(&0) {
                    return Err(nvs_err(format!("string `{key}` contains NUL")));
                }
                data.push(0);
                if data.len() > NVS_MAX_STRING_LEN {
                    return Err(nvs_err(format!(
                        "string `{key}` exceeds {NVS_MAX_STRING_LEN} bytes"
                    )));
                }
                let body = padded(&data);
                let span = 1 + body.len() / NVS_ENTRY_SIZE;
                let crc = nvs_crc32(&[&data]);
                let mut entries = entry_header(
                    ns,
                    TYPE_SZ,
                    span as u8,
                    0xFF,
                    key,
                    varlen_data(data.len(), crc),
                )
                .to_vec();
                entries.extend_from_slice(&body);
                // Like nvs_partition_gen.py, a string never ends exactly on the last entry of a page.
                self.reserve((span + 1).min(NVS_ENTRIES_PER_PAGE))?
                    .write(&entries);
            }
            NvsValue::Blob(data) => {
                // v2 blobs: BLOB_DATA chunks (each fits one page) followed by a BLOB_IDX entry.
                let mut chunk_count: u8 = 0;
                let mut rest = &data[..];
                loop {
                    if self.pages.last().unwrap().free() < 2 {
                        self.reserve(NVS_ENTRIES_PER_PAGE)?;
                    }
                    let room = (self.pages.last().unwrap().free() - 1) * NVS_ENTRY_SIZE;
                    let n = rest.len().min(room);
                    let (chunk, tail) = rest.split_at(n);
                    let body = padded(chunk);
                    let span = 1 + body.len() / NVS_ENTRY_SIZE;
                    let mut entries = entry_header(
                        ns,
                        TYPE_BLOB_DATA,
                        span as u8,
                        chunk_count,
                        key,
                        varlen_data(chunk.len(), nvs_crc32(&[chunk])),
                    )
                    .to_vec();
                    entries.extend_from_slice(&body);
                    self.reserve(span)?.write(&entries);
                    chunk_count = chunk_count
                        .checked_add(1)
                        .ok_or_else(|| nvs_err(format!("blob `{key}` is too large")))?;
                    rest = tail;
                    if rest.is_empty() {
                        break;
                    }
                }
                let mut d = [0xFFu8; 8];
                d[0..4].copy_from_slice(&(data.len() as u32).to_le_bytes());
                d[4] = chunk_count;
                d[5] = 0;
                let e = entry_header(ns, TYPE_BLOB_IDX, 1, 0xFF, key, d);
                self.reserve(1)?.write(&e);
            }
            _ => unreachable!(),
        }
        Ok(self)
    }

    /// The partition image: written pages followed by erased (0xFF) pages.
    pub fn finish(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size);
        for p in &self.pages {
            out.extend_from_slice(&p.buf);
        }
        out.resize(self.size, 0xFF);
        out
    }
}

/// `fctry.bin` (24 KiB, NVS v2): namespace `mf` with blob `logic_pubkey` (32-byte Ed25519
/// verify key), `u16 product_id`, optional string `product_name` (Matter ProductName), and
/// optional per-device Matter commissioning credentials (`u32 passcode`, `u16 discrim`). `fabric`: membership
/// of MatterForge's own fabric, which the device takes up once it is paired with another app.
pub fn generate_fctry_nvs_with_commissioning(
    logic_pubkey: &[u8; 32],
    product_id: u16,
    product_name: Option<&str>,
    passcode: Option<u32>,
    discriminator: Option<u16>,
    fabric: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let mut img = NvsImage::new(FCTRY_PARTITION_SIZE)?;
    img.namespace(FCTRY_NAMESPACE)?
        .set(
            FCTRY_KEY_LOGIC_PUBKEY,
            NvsValue::Blob(logic_pubkey.to_vec()),
        )?
        .set(FCTRY_KEY_PRODUCT_ID, NvsValue::U16(product_id))?;
    if let Some(name) = product_name {
        if name.trim().is_empty() || name.len() > MAX_PRODUCT_NAME_LEN {
            return Err(nvs_err(format!(
                "product name {name:?} must be 1-{MAX_PRODUCT_NAME_LEN} bytes"
            )));
        }
        img.set(FCTRY_KEY_PRODUCT_NAME, NvsValue::Str(name.to_string()))?;
    }
    if let Some(p) = passcode {
        if !is_valid_matter_passcode(p) {
            return Err(nvs_err(format!("invalid Matter setup passcode {p}")));
        }
        img.set(FCTRY_KEY_PASSCODE, NvsValue::U32(p))?;
    }
    if let Some(d) = discriminator {
        if d > 0x0FFF {
            return Err(nvs_err(format!("discriminator {d} exceeds 12-bit max 4095")));
        }
        img.set(FCTRY_KEY_DISCRIMINATOR, NvsValue::U16(d))?;
    }
    if let Some(fabric) = fabric {
        img.set(FCTRY_KEY_FABRIC, NvsValue::Blob(fabric.to_vec()))?;
    }
    Ok(img.finish())
}

/// `fctry.bin` (24 KiB, NVS v2): namespace `mf` with blob `logic_pubkey` (32-byte Ed25519
/// verify key), `u16 product_id` (Matter ProductID) and optional string `product_name`.
pub fn generate_fctry_nvs(
    logic_pubkey: &[u8; 32],
    product_id: u16,
    product_name: Option<&str>,
) -> Result<Vec<u8>> {
    generate_fctry_nvs_with_commissioning(logic_pubkey, product_id, product_name, None, None, None)
}

fn entry_state(page: &[u8], i: usize) -> u8 {
    let bit = i * 2;
    (page[BITMAP_OFFSET + bit / 8] >> (bit % 8)) & 0b11
}

fn key_of(e: &[u8]) -> Result<String> {
    let raw = &e[8..24];
    let len = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    std::str::from_utf8(&raw[..len])
        .map(str::to_string)
        .map_err(|_| nvs_err("non-UTF-8 key"))
}

/// Parse an NVS v2 image, validating page header CRCs, entry CRCs, data CRCs and entry-state
/// bitmaps. Returns the live (WRITTEN) key/value pairs; blobs are reassembled from their chunks.
pub fn parse_nvs(image: &[u8]) -> Result<Vec<NvsEntry>> {
    if image.is_empty() || image.len() % NVS_PAGE_SIZE != 0 {
        return Err(nvs_err(format!(
            "image size {} is not a multiple of 4096",
            image.len()
        )));
    }
    struct Raw {
        ns: u8,
        ty: u8,
        chunk: u8,
        key: String,
        data: [u8; 8],
        body: Vec<u8>,
    }
    let mut raws = Vec::new();
    let mut seqs = Vec::new();
    for (pi, page) in image.chunks(NVS_PAGE_SIZE).enumerate() {
        let state = u32::from_le_bytes(page[0..4].try_into().unwrap());
        if state == PAGE_STATE_EMPTY {
            if page.iter().any(|&b| b != 0xFF) {
                return Err(nvs_err(format!("page {pi} is EMPTY but not erased")));
            }
            continue;
        }
        if state != PAGE_STATE_ACTIVE && state != PAGE_STATE_FULL {
            return Err(nvs_err(format!(
                "page {pi} has unsupported state {state:#010x}"
            )));
        }
        let crc = u32::from_le_bytes(page[28..32].try_into().unwrap());
        if crc != nvs_crc32(&[&page[4..28]]) {
            return Err(nvs_err(format!("page {pi} header CRC mismatch")));
        }
        if page[8] != PAGE_VERSION_2 {
            return Err(nvs_err(format!(
                "page {pi} version {:#04x} is not NVS v2 (0xFE)",
                page[8]
            )));
        }
        let seq = u32::from_le_bytes(page[4..8].try_into().unwrap());
        if seqs.contains(&seq) {
            return Err(nvs_err(format!("duplicate page sequence number {seq}")));
        }
        seqs.push(seq);

        let mut i = 0;
        while i < NVS_ENTRIES_PER_PAGE {
            let st = entry_state(page, i);
            let e = &page[ENTRIES_OFFSET + i * NVS_ENTRY_SIZE..][..NVS_ENTRY_SIZE];
            match st {
                ENTRY_STATE_EMPTY => {
                    if e.iter().any(|&b| b != 0xFF) {
                        return Err(nvs_err(format!(
                            "page {pi} entry {i} is EMPTY but has data"
                        )));
                    }
                    i += 1;
                    continue;
                }
                ENTRY_STATE_WRITTEN | ENTRY_STATE_ERASED => {}
                _ => return Err(nvs_err(format!("page {pi} entry {i}: invalid state 0b01"))),
            }
            let span = e[2] as usize;
            if span == 0 || i + span > NVS_ENTRIES_PER_PAGE {
                return Err(nvs_err(format!("page {pi} entry {i}: bad span {span}")));
            }
            for j in i + 1..i + span {
                if entry_state(page, j) != st {
                    return Err(nvs_err(format!(
                        "page {pi} entry {i}: span entry {j} has a different state"
                    )));
                }
            }
            if st == ENTRY_STATE_ERASED {
                i += span;
                continue;
            }
            let crc = u32::from_le_bytes(e[4..8].try_into().unwrap());
            if crc != nvs_crc32(&[&e[0..4], &e[8..32]]) {
                return Err(nvs_err(format!("page {pi} entry {i}: header CRC mismatch")));
            }
            let body_start = ENTRIES_OFFSET + (i + 1) * NVS_ENTRY_SIZE;
            let body = page[body_start..body_start + (span - 1) * NVS_ENTRY_SIZE].to_vec();
            raws.push(Raw {
                ns: e[0],
                ty: e[1],
                chunk: e[3],
                key: key_of(e)?,
                data: e[24..32].try_into().unwrap(),
                body,
            });
            i += span;
        }
    }

    let mut ns_names = std::collections::BTreeMap::new();
    for r in raws.iter().filter(|r| r.ns == 0) {
        if r.ty != TYPE_U8 {
            return Err(nvs_err(format!("namespace entry `{}` is not U8", r.key)));
        }
        ns_names.insert(r.data[0], r.key.clone());
    }
    let varlen = |r: &Raw| -> Result<Vec<u8>> {
        let size = u16::from_le_bytes([r.data[0], r.data[1]]) as usize;
        let crc = u32::from_le_bytes(r.data[4..8].try_into().unwrap());
        let data = r
            .body
            .get(..size)
            .ok_or_else(|| nvs_err(format!("`{}`: size {size} exceeds its span", r.key)))?;
        if nvs_crc32(&[data]) != crc {
            return Err(nvs_err(format!("`{}`: data CRC mismatch", r.key)));
        }
        Ok(data.to_vec())
    };

    let mut out = Vec::new();
    for r in raws.iter().filter(|r| r.ns != 0) {
        let namespace = ns_names
            .get(&r.ns)
            .cloned()
            .ok_or_else(|| nvs_err(format!("`{}` uses unknown namespace index {}", r.key, r.ns)))?;
        let d = r.data;
        let value = match r.ty {
            TYPE_U8 => NvsValue::U8(d[0]),
            TYPE_I8 => NvsValue::I8(d[0] as i8),
            TYPE_U16 => NvsValue::U16(u16::from_le_bytes([d[0], d[1]])),
            TYPE_I16 => NvsValue::I16(i16::from_le_bytes([d[0], d[1]])),
            TYPE_U32 => NvsValue::U32(u32::from_le_bytes(d[0..4].try_into().unwrap())),
            TYPE_I32 => NvsValue::I32(i32::from_le_bytes(d[0..4].try_into().unwrap())),
            TYPE_U64 => NvsValue::U64(u64::from_le_bytes(d)),
            TYPE_I64 => NvsValue::I64(i64::from_le_bytes(d)),
            TYPE_SZ => {
                let mut s = varlen(r)?;
                if s.pop() != Some(0) {
                    return Err(nvs_err(format!("string `{}` is not NUL-terminated", r.key)));
                }
                NvsValue::Str(
                    String::from_utf8(s)
                        .map_err(|_| nvs_err(format!("string `{}` is not UTF-8", r.key)))?,
                )
            }
            TYPE_BLOB_DATA => continue,
            TYPE_BLOB_IDX => {
                let size = u32::from_le_bytes(d[0..4].try_into().unwrap()) as usize;
                let (count, start) = (d[4], d[5]);
                let mut blob = Vec::with_capacity(size);
                for c in start..start.saturating_add(count) {
                    let chunk = raws
                        .iter()
                        .find(|x| {
                            x.ns == r.ns && x.ty == TYPE_BLOB_DATA && x.key == r.key && x.chunk == c
                        })
                        .ok_or_else(|| nvs_err(format!("blob `{}` is missing chunk {c}", r.key)))?;
                    blob.extend_from_slice(&varlen(chunk)?);
                }
                if blob.len() != size {
                    return Err(nvs_err(format!(
                        "blob `{}`: index says {size} bytes, chunks hold {}",
                        r.key,
                        blob.len()
                    )));
                }
                NvsValue::Blob(blob)
            }
            other => {
                return Err(nvs_err(format!(
                    "`{}`: unsupported type {other:#04x}",
                    r.key
                )))
            }
        };
        out.push(NvsEntry {
            namespace,
            key: r.key.clone(),
            value,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBKEY: [u8; 32] = [
        0x4e, 0x53, 0xd1, 0x72, 0xc3, 0x4a, 0xe7, 0x63, 0x55, 0x06, 0x12, 0xd2, 0x33, 0x33, 0xb5,
        0x52, 0xe0, 0xd4, 0x3b, 0xf2, 0x7a, 0x9b, 0x63, 0x50, 0xce, 0x61, 0xb0, 0x10, 0x70, 0x31,
        0xaa, 0xe6,
    ];

    fn entry(img: &[u8], page: usize, i: usize) -> &[u8] {
        &img[page * NVS_PAGE_SIZE + ENTRIES_OFFSET + i * NVS_ENTRY_SIZE..][..NVS_ENTRY_SIZE]
    }

    #[test]
    fn crc_matches_zlib_with_ffffffff_seed() {
        // python3 -c "import zlib; print(hex(zlib.crc32(b'123456789', 0xFFFFFFFF)))"
        assert_eq!(nvs_crc32(&[b"123456789"]), 0xd202_d277);
        assert_eq!(nvs_crc32(&[b"1234", b"56789"]), 0xd202_d277);
    }

    #[test]
    fn fctry_layout_is_esp_idf_nvs_v2() {
        let img = generate_fctry_nvs(&PUBKEY, 0x8123, None).unwrap();
        assert_eq!(img.len(), 0x6000);

        // Page 0 header: ACTIVE, seq 0, version 0xFE, reserved 0xFF, CRC over [4..28).
        assert_eq!(&img[0..4], &PAGE_STATE_ACTIVE.to_le_bytes());
        assert_eq!(&img[4..8], &[0, 0, 0, 0]);
        assert_eq!(img[8], 0xFE);
        assert!(img[9..28].iter().all(|&b| b == 0xFF));
        // python3 -c "import zlib; print(hex(zlib.crc32(bytes(4)+b'\xfe'+b'\xff'*19, 0xFFFFFFFF)))"
        assert_eq!(&img[28..32], &0xb9ba_2d84u32.to_le_bytes());

        // 5 WRITTEN entries (ns, blob data + 1 data entry, blob idx, u16) -> 0b10 pairs.
        assert_eq!(img[32], 0b1010_1010);
        assert_eq!(img[33], 0b1111_1110);
        assert!(img[34..64].iter().all(|&b| b == 0xFF));

        let ns = entry(&img, 0, 0);
        assert_eq!(&ns[0..4], &[0x00, TYPE_U8, 1, 0xFF]);
        assert_eq!(&ns[8..11], b"mf\0");
        assert_eq!(&ns[24..32], &[1, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);

        let data = entry(&img, 0, 1);
        assert_eq!(&data[0..4], &[0x01, TYPE_BLOB_DATA, 2, 0x00]);
        assert_eq!(&data[8..21], b"logic_pubkey\0");
        assert_eq!(&data[24..28], &[32, 0, 0xFF, 0xFF]);
        assert_eq!(&data[28..32], &nvs_crc32(&[&PUBKEY]).to_le_bytes());
        assert_eq!(entry(&img, 0, 2), &PUBKEY);

        let idx = entry(&img, 0, 3);
        assert_eq!(&idx[0..4], &[0x01, TYPE_BLOB_IDX, 1, 0xFF]);
        assert_eq!(&idx[24..32], &[32, 0, 0, 0, 1, 0, 0xFF, 0xFF]);

        let pid = entry(&img, 0, 4);
        assert_eq!(&pid[0..4], &[0x01, TYPE_U16, 1, 0xFF]);
        assert_eq!(&pid[8..19], b"product_id\0");
        assert_eq!(
            &pid[24..32],
            &[0x23, 0x81, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]
        );

        for e in [ns, data, idx, pid] {
            let crc = u32::from_le_bytes(e[4..8].try_into().unwrap());
            assert_eq!(crc, nvs_crc32(&[&e[0..4], &e[8..32]]));
        }
        // Rest of page 0 and pages 1..6 are erased.
        assert!(img[64 + 5 * 32..].iter().all(|&b| b == 0xFF));
    }

    #[test]
    fn fctry_roundtrips_through_parser() {
        let img = generate_fctry_nvs(&PUBKEY, 0xBEEF, None).unwrap();
        let entries = parse_nvs(&img).unwrap();
        assert_eq!(
            entries,
            vec![
                NvsEntry {
                    namespace: "mf".into(),
                    key: "logic_pubkey".into(),
                    value: NvsValue::Blob(PUBKEY.to_vec()),
                },
                NvsEntry {
                    namespace: "mf".into(),
                    key: "product_id".into(),
                    value: NvsValue::U16(0xBEEF),
                },
            ]
        );
    }

    #[test]
    fn a_fabric_membership_fits_next_to_everything_else() {
        let name = "x".repeat(MAX_PRODUCT_NAME_LEN);
        // Certificates have at most 400 bytes
        let fabric = vec![7; 1000];
        let (pin, disc) = (Some(12_345_679), Some(7));
        let image =
            generate_fctry_nvs_with_commissioning(&PUBKEY, 1, Some(&name), pin, disc, Some(&fabric))
                .unwrap();
        assert_eq!(image.len(), FCTRY_PARTITION_SIZE);
        let entries = parse_nvs(&image).unwrap();
        let found = entries.iter().find(|e| e.key == FCTRY_KEY_FABRIC).unwrap();
        assert_eq!(found.value, NvsValue::Blob(fabric));
    }

    #[test]
    fn fctry_product_name_roundtrips_and_is_bounded() {
        let name = "Розетка Kitchen"; // 22 bytes of UTF-8
        let img = generate_fctry_nvs(&PUBKEY, 0x8000, Some(name)).unwrap();
        let entries = parse_nvs(&img).unwrap();
        assert_eq!(
            entries.last(),
            Some(&NvsEntry {
                namespace: "mf".into(),
                key: "product_name".into(),
                value: NvsValue::Str(name.into()),
            })
        );
        assert!(generate_fctry_nvs(&PUBKEY, 0x8000, Some(&"x".repeat(32))).is_ok());
        assert!(generate_fctry_nvs(&PUBKEY, 0x8000, Some(&"x".repeat(33))).is_err());
        assert!(generate_fctry_nvs(&PUBKEY, 0x8000, Some(" ")).is_err());
    }

    #[test]
    fn parser_rejects_corruption() {
        let img = generate_fctry_nvs(&PUBKEY, 1, None).unwrap();
        for (off, what) in [
            (5, "page header"),
            (64 + 32 + 10, "entry header"),
            (64 + 64 + 3, "blob data"),
            (64 + 4 * 32 + 24, "u16 value"),
            (33, "bitmap"),
        ] {
            let mut t = img.clone();
            t[off] ^= 0x01;
            assert!(parse_nvs(&t).is_err(), "{what}");
        }
        assert!(parse_nvs(&img[..100]).is_err());
    }

    #[test]
    fn multi_page_blobs_strings_and_primitives_roundtrip() {
        let big: Vec<u8> = (0..9000u32).map(|i| (i * 7) as u8).collect();
        let mut img = NvsImage::new(0x6000).unwrap();
        img.namespace("one")
            .unwrap()
            .set("big", NvsValue::Blob(big.clone()))
            .unwrap()
            .set("s", NvsValue::Str("hello nvs".into()))
            .unwrap()
            .set("i8", NvsValue::I8(-5))
            .unwrap()
            .set("u64", NvsValue::U64(u64::MAX - 1))
            .unwrap();
        img.namespace("two")
            .unwrap()
            .set("i32", NvsValue::I32(-123456))
            .unwrap();
        let bytes = img.finish();
        // Earlier pages are FULL, the last written page ACTIVE, the reserved page EMPTY.
        assert_eq!(&bytes[0..4], &PAGE_STATE_FULL.to_le_bytes());
        assert_eq!(&bytes[4096 + 4..4096 + 8], &1u32.to_le_bytes());
        assert!(bytes[5 * 4096..].iter().all(|&b| b == 0xFF));
        let entries = parse_nvs(&bytes).unwrap();
        let get = |ns: &str, k: &str| {
            entries
                .iter()
                .find(|e| e.namespace == ns && e.key == k)
                .map(|e| e.value.clone())
        };
        assert_eq!(get("one", "big"), Some(NvsValue::Blob(big)));
        assert_eq!(get("one", "s"), Some(NvsValue::Str("hello nvs".into())));
        assert_eq!(get("one", "i8"), Some(NvsValue::I8(-5)));
        assert_eq!(get("one", "u64"), Some(NvsValue::U64(u64::MAX - 1)));
        assert_eq!(get("two", "i32"), Some(NvsValue::I32(-123456)));

        let mut full = NvsImage::new(0x3000).unwrap();
        full.namespace("x").unwrap();
        assert!(full.set("big", NvsValue::Blob(vec![0; 9000])).is_err());
        assert!(NvsImage::new(0x2000).is_err());
        assert!(NvsImage::new(0x6000)
            .unwrap()
            .set("k", NvsValue::U8(1))
            .is_err());
    }
}
