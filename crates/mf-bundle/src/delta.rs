//! `MFD1`: a signed update as the difference to the firmware that the device runs. Every update is sent like this if the
//! sender has that firmware.
//!
//! ```text
//! "MFD1" | u32 base_len | u8 base_id[32] | u32 update_len | patch
//! ```
//!
//! The patch turns `firmware.bin` of the device (`base_len` bytes, told by its [`firmware_id`]) into a complete `MFOT`,
//! which the device then checks as if it had been sent whole: nothing here is signed. The device's decoder is
//! `firmware/core/components/logic_loader/mf_delta.c`.
//!
//! The patch is a list of records, until `update_len` bytes are made:
//!
//! ```text
//! seek        move in the old firmware, from the end of the last record
//! diff_len    this many bytes are old bytes + a difference: runs of zeros, which cost next to nothing, and others
//! extra_len   this many are new
//! ```
//!
//! Code that only moved has the same bytes, except for the addresses in it. The numbers and bytes go through an adaptive
//! binary range coder (that of LZMA, with a faster adaptation), whose contexts are chosen for RISC-V code.

use sha2::{Digest, Sha256};

use crate::ota_envelope::{ESP_IMAGE_HEADER_LEN, ESP_IMAGE_MAGIC};
use crate::{BundleError, Result};

const MF_DELTA_MAGIC: [u8; 4] = *b"MFD1";
const MF_DELTA_HEADER_LEN: usize = 44;
/// In every firmware that takes a delta (an error message of `mf_ota.c`).
const SUPPORT_MARKER: &[u8] = b"mf-delta-1";

const ONE: u16 = 1 << 12;
const ADAPT: u32 = 4;
const TOP: u32 = 1 << 24;

fn bad(msg: impl Into<String>) -> BundleError {
    BundleError::Envelope(msg.into())
}

/// What tells one `firmware.bin` from another: the SHA-256 that ESP-IDF appends to it, and that the device can read from
/// its flash.
pub fn firmware_id(firmware: &[u8]) -> Result<[u8; 32]> {
    let appended = firmware.len() > ESP_IMAGE_HEADER_LEN + 32
        && firmware[0] == ESP_IMAGE_MAGIC
        && firmware[23] == 1;
    if appended {
        let (image, id) = firmware.split_at(firmware.len() - 32);
        if Sha256::digest(image).as_slice() == id {
            return Ok(id.try_into().expect("32 bytes"));
        }
    }
    Err(bad(
        "not an ESP-IDF app image with an appended SHA-256 digest",
    ))
}

/// Whether a device that runs `firmware` takes a delta.
pub fn takes_delta(firmware: &[u8]) -> bool {
    firmware
        .windows(SUPPORT_MARKER.len())
        .any(|w| w == SUPPORT_MARKER)
}

/// `update` (a signed `MFOT`) for a device that runs `base`. It is applied once here, so what comes out works.
pub fn make_delta(base: &[u8], update: &[u8]) -> Result<Vec<u8>> {
    let id = firmware_id(base)?;
    let len = |n: usize| u32::try_from(n).map_err(|_| bad("too large for a delta"));
    let mut out = MF_DELTA_MAGIC.to_vec();
    out.extend(len(base.len())?.to_le_bytes());
    out.extend(id);
    out.extend(len(update.len())?.to_le_bytes());
    out.extend(encode(base, update)?);
    if apply_delta(base, &out)? != update {
        return Err(bad("the delta does not give the update back"));
    }
    Ok(out)
}

/// What the device does.
pub fn apply_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>> {
    if delta.len() < MF_DELTA_HEADER_LEN || delta[..4] != MF_DELTA_MAGIC {
        return Err(bad("not a delta"));
    }
    let u32_at = |i: usize| u32::from_le_bytes(delta[i..i + 4].try_into().expect("4 bytes"));
    if u32_at(4) as usize != base.len() || delta[8..40] != firmware_id(base)? {
        return Err(bad("the delta is for other firmware"));
    }
    decode(base, &delta[MF_DELTA_HEADER_LEN..], u32_at(40) as usize)
        .ok_or_else(|| bad("the delta is damaged"))
}

struct Record<'a> {
    old: usize,
    diff: &'a [u8],
    extra: &'a [u8],
}

fn encode(old: &[u8], new: &[u8]) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    bsdiff::diff(old, new, &mut raw).map_err(|e| bad(format!("comparing: {e}")))?;
    let records = records(&raw);

    let mut rc = Encoder::new();
    let mut m = Models::new();
    let (mut pos, mut old_pos) = (0, 0);
    for r in &records {
        let seek = r.old as i64 - old_pos as i64;
        rc.number(&mut m.seek, ((seek << 1) ^ (seek >> 63)) as u32);
        rc.number(&mut m.diff_len, r.diff.len() as u32);
        rc.number(&mut m.extra_len, r.extra.len() as u32);

        let mut rest = r.diff;
        while !rest.is_empty() {
            let zeros = rest.iter().take_while(|b| **b == 0).count();
            rc.number(&mut m.zeros[pos & 3], zeros as u32);
            pos += zeros;
            rest = &rest[zeros..];
            if rest.is_empty() {
                break;
            }
            let others = rest.iter().take_while(|b| **b != 0).count();
            rc.number(&mut m.others, others as u32 - 1);
            let mut context = pos & 3;
            for &b in &rest[..others] {
                rc.byte(&mut m.diff[context], b);
                context = 4 + usize::from(b >> 4);
            }
            pos += others;
            rest = &rest[others..];
        }
        let mut context = 0;
        for &b in r.extra {
            rc.byte(&mut m.extra[context], b);
            context = usize::from(b >> 4);
        }
        pos += r.extra.len();
        old_pos = r.old + r.diff.len();
    }
    Ok(rc.finish())
}

/// bsdiff's own format: for each record the lengths of diff and extra and the seek after them, and then both.
fn records(raw: &[u8]) -> Vec<Record<'_>> {
    let number = |i: usize| {
        let v = u64::from_le_bytes(raw[i..i + 8].try_into().expect("8 bytes"));
        let magnitude = (v & !(1 << 63)) as i64;
        if v >> 63 == 1 {
            -magnitude
        } else {
            magnitude
        }
    };
    let (mut out, mut at, mut old) = (Vec::new(), 0, 0i64);
    while at < raw.len() {
        let (diff, extra, seek) = (
            number(at) as usize,
            number(at + 8) as usize,
            number(at + 16),
        );
        let start = at + 24;
        at = start + diff + extra;
        if diff + extra > 0 {
            out.push(Record {
                // Nothing is read from there without a diff
                old: if diff > 0 { old as usize } else { 0 },
                diff: &raw[start..start + diff],
                extra: &raw[start + diff..at],
            });
        }
        old += diff as i64 + seek;
    }
    out
}

fn decode(old: &[u8], patch: &[u8], new_len: usize) -> Option<Vec<u8>> {
    let mut rc = Decoder::new(patch)?;
    let mut m = Models::new();
    let mut out = Vec::new();
    let mut old_pos = 0usize;
    while out.len() < new_len {
        let seek = rc.number(&mut m.seek);
        let seek = i64::from(seek >> 1) ^ -i64::from(seek & 1);
        let mut diff = rc.number(&mut m.diff_len) as usize;
        let extra = rc.number(&mut m.extra_len) as usize;
        old_pos = usize::try_from(old_pos as i64 + seek).ok()?;
        if diff + extra == 0
            || diff + extra > new_len - out.len()
            || old_pos > old.len()
            || diff > old.len() - old_pos
        {
            return None;
        }
        while diff > 0 {
            let zeros = rc.number(&mut m.zeros[out.len() & 3]) as usize;
            diff = diff.checked_sub(zeros)?;
            out.extend_from_slice(&old[old_pos..old_pos + zeros]);
            old_pos += zeros;
            if diff == 0 {
                break;
            }
            let others = rc.number(&mut m.others) as usize + 1;
            diff = diff.checked_sub(others)?;
            let mut context = out.len() & 3;
            for _ in 0..others {
                let b = rc.byte(&mut m.diff[context]);
                out.push(old[old_pos].wrapping_add(b));
                old_pos += 1;
                context = 4 + usize::from(b >> 4);
            }
            if rc.overrun {
                return None;
            }
        }
        let mut context = 0;
        for _ in 0..extra {
            let b = rc.byte(&mut m.extra[context]);
            out.push(b);
            context = usize::from(b >> 4);
        }
        if rc.overrun {
            return None;
        }
    }
    (out.len() == new_len && rc.input.is_empty()).then_some(out)
}

/// For numbers: how many bits follow the first one, then the first two of them. The rest is as good as random.
struct Number {
    len: [u16; 32],
    top: [[u16; 3]; 32],
}

struct Models {
    seek: Number,
    diff_len: Number,
    extra_len: Number,
    /// By the place in a word of the update.
    zeros: [Number; 4],
    others: Number,
    /// The first byte of a run by its place in the word, the others by the one before.
    diff: Vec<[u16; 256]>,
    extra: Vec<[u16; 256]>,
}

impl Models {
    fn new() -> Self {
        let number = || Number {
            len: [ONE / 2; 32],
            top: [[ONE / 2; 3]; 32],
        };
        Self {
            seek: number(),
            diff_len: number(),
            extra_len: number(),
            zeros: [number(), number(), number(), number()],
            others: number(),
            diff: vec![[ONE / 2; 256]; 20],
            extra: vec![[ONE / 2; 256]; 16],
        }
    }
}

struct Encoder {
    low: u64,
    range: u32,
    cache: u8,
    /// The cached byte and the 0xFF after it, which a carry can still change.
    held: usize,
    out: Vec<u8>,
}

impl Encoder {
    fn new() -> Self {
        Self {
            low: 0,
            range: u32::MAX,
            cache: 0,
            held: 1,
            out: Vec::new(),
        }
    }

    fn shift(&mut self) {
        if self.low < 0xFF00_0000 || self.low > u64::from(u32::MAX) {
            let carry = (self.low >> 32) as u8;
            self.out.push(self.cache.wrapping_add(carry));
            for _ in 1..self.held {
                self.out.push(0xFFu8.wrapping_add(carry));
            }
            self.held = 0;
            self.cache = (self.low >> 24) as u8;
        }
        self.held += 1;
        self.low = (self.low & 0x00FF_FFFF) << 8;
    }

    fn normalize(&mut self) {
        while self.range < TOP {
            self.range <<= 8;
            self.shift();
        }
    }

    fn bit(&mut self, p: &mut u16, bit: u32) {
        let bound = (self.range >> 12) * u32::from(*p);
        if bit == 0 {
            self.range = bound;
            *p += (ONE - *p) >> ADAPT;
        } else {
            self.low += u64::from(bound);
            self.range -= bound;
            *p -= *p >> ADAPT;
        }
        self.normalize();
    }

    fn byte(&mut self, tree: &mut [u16; 256], b: u8) {
        let mut node = 1;
        for i in (0..8).rev() {
            let bit = u32::from(b >> i & 1);
            self.bit(&mut tree[node], bit);
            node = node << 1 | bit as usize;
        }
    }

    /// Up to `u32::MAX - 1`.
    fn number(&mut self, model: &mut Number, v: u32) {
        let v = v + 1;
        let len = v.ilog2();
        let mut node = 1;
        for i in (0..5).rev() {
            let bit = len >> i & 1;
            self.bit(&mut model.len[node], bit);
            node = node << 1 | bit as usize;
        }
        let mut context = 0;
        for (n, i) in (0..len).rev().enumerate() {
            let bit = v >> i & 1;
            if n < 2 {
                self.bit(&mut model.top[len as usize][context], bit);
                context = 1 + bit as usize;
            } else {
                self.range >>= 1;
                self.low += u64::from(self.range * bit);
                self.normalize();
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        for _ in 0..5 {
            self.shift();
        }
        self.out
    }
}

struct Decoder<'a> {
    range: u32,
    code: u32,
    input: &'a [u8],
    overrun: bool,
}

impl<'a> Decoder<'a> {
    fn new(patch: &'a [u8]) -> Option<Self> {
        let (head, input) = patch.split_at_checked(5)?;
        (head[0] == 0).then(|| Self {
            range: u32::MAX,
            code: u32::from_be_bytes([head[1], head[2], head[3], head[4]]),
            input,
            overrun: false,
        })
    }

    fn normalize(&mut self) {
        while self.range < TOP {
            self.range <<= 8;
            let next = self.input.split_first();
            self.overrun |= next.is_none();
            let (b, rest) = next.unwrap_or((&0, &[]));
            self.code = self.code << 8 | u32::from(*b);
            self.input = rest;
        }
    }

    fn bit(&mut self, p: &mut u16) -> u32 {
        let bound = (self.range >> 12) * u32::from(*p);
        let bit = if self.code < bound {
            self.range = bound;
            *p += (ONE - *p) >> ADAPT;
            0
        } else {
            self.code -= bound;
            self.range -= bound;
            *p -= *p >> ADAPT;
            1
        };
        self.normalize();
        bit
    }

    fn byte(&mut self, tree: &mut [u16; 256]) -> u8 {
        let mut node = 1;
        while node < 256 {
            node = node << 1 | self.bit(&mut tree[node]) as usize;
        }
        node as u8
    }

    fn number(&mut self, model: &mut Number) -> u32 {
        let mut node = 1;
        while node < 32 {
            node = node << 1 | self.bit(&mut model.len[node]) as usize;
        }
        let len = node - 32;
        let (mut v, mut context) = (1u32, 0);
        for n in 0..len {
            let bit = if n < 2 {
                let bit = self.bit(&mut model.top[len][context]);
                context = 1 + bit as usize;
                bit
            } else {
                self.range >>= 1;
                let bit = u32::from(self.code >= self.range);
                self.code -= self.range * bit;
                self.normalize();
                bit
            };
            v = v << 1 | bit;
        }
        v - 1
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::{
        keypair_from_seed, ConfigSection, EndpointConfig, LogicBundle, OtaEnvelope, RoutesSection,
        JS_BYTECODE_MAGIC, JS_BYTECODE_VERSION_32, MF_STDLIB_FINGERPRINT,
    };

    fn random(n: usize, mut seed: u32) -> impl Iterator<Item = u8> {
        (0..n).map(move |_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
    }

    fn image(body: &[u8]) -> Vec<u8> {
        let mut image = vec![0; ESP_IMAGE_HEADER_LEN + 4];
        (image[0], image[1], image[12], image[23]) = (ESP_IMAGE_MAGIC, 1, 0x0D, 1);
        image.extend((body.len() as u32).to_le_bytes());
        image.extend_from_slice(body);
        image.resize((image.len() + 16) & !15, 0);
        let id = Sha256::digest(&image);
        image.extend(id);
        image
    }

    /// Code that moved by 10 bytes, with every 64th byte an address that changed by that.
    fn firmwares() -> (Vec<u8>, Vec<u8>) {
        let old: Vec<u8> = random(20_000, 1).collect();
        let mut new = old[..5_000].to_vec();
        new.extend(random(10, 2));
        new.extend(old[5_000..].iter().enumerate().map(|(i, b)| {
            if i % 64 == 0 {
                b.wrapping_add(10)
            } else {
                *b
            }
        }));
        (image(&old), image(&new))
    }

    #[test]
    fn code_that_moved_costs_little() {
        let (old, new) = firmwares();
        let delta = make_delta(&old, &new).unwrap();
        assert_eq!(apply_delta(&old, &delta).unwrap(), new);
        assert!(delta.len() < 500, "{} bytes", delta.len());

        let same = make_delta(&old, &old).unwrap();
        assert!(same.len() < MF_DELTA_HEADER_LEN + 20, "{}", same.len());

        let other = image(&random(30_000, 3).collect::<Vec<_>>());
        let delta = make_delta(&old, &other).unwrap();
        assert!(delta.len() < other.len() + other.len() / 20, "random data");
        make_delta(&old, b"x").unwrap();
    }

    #[test]
    fn a_damaged_or_foreign_delta_is_refused() {
        let (old, new) = firmwares();
        let delta = make_delta(&old, &new).unwrap();
        assert!(apply_delta(&new, &delta).is_err(), "other firmware");
        assert!(make_delta(&old[..1000], &new).is_err(), "no digest");
        for n in 0..delta.len() {
            assert!(apply_delta(&old, &delta[..n]).is_err(), "cut at {n}");
        }
        let mut long = delta.clone();
        long.push(0);
        assert!(apply_delta(&old, &long).is_err());
        // Nobody signed it: it may give anything, but must not panic
        for i in MF_DELTA_HEADER_LEN..delta.len() {
            let mut bad = delta.clone();
            bad[i] ^= 0x41;
            let _ = apply_delta(&old, &bad);
        }
    }

    /// The same files as `firmware/core/test/host/test_ota_host.c` gives to the device's decoder. After a change of the
    /// format or of the stdlib: `UPDATE_FIXTURES=1 cargo test -p mf-bundle fixtures`.
    #[test]
    fn the_fixtures_of_the_firmware_test_are_current() {
        let key = keypair_from_seed(b"matterforge-host-test-seed-0001\0").unwrap();
        let mut bytecode = JS_BYTECODE_MAGIC.to_le_bytes().to_vec();
        bytecode.extend(JS_BYTECODE_VERSION_32.to_le_bytes());
        bytecode.extend(random(600, 4));
        let config = ConfigSection {
            endpoints: vec![EndpointConfig {
                local_id: 1,
                device_type_id: 0x0100,
                slug: "light".into(),
                name: "Light".into(),
                cluster_ids: vec![0x0006],
            }],
            buses: Vec::new(),
        };
        let logic = LogicBundle {
            bundle_seq: 20,
            mquickjs_bc_version: JS_BYTECODE_VERSION_32,
            config,
            routes: RoutesSection::default(),
            bytecode,
        }
        .encode_signed(&key)
        .unwrap();
        let (base, firmware) = firmwares();
        let update = OtaEnvelope {
            ota_seq: 20,
            chip_id: 0x0D,
            product_id: 0x9A31,
            fw_stdlib_fp: MF_STDLIB_FINGERPRINT,
            fw_cluster_mask: 1 << 3,
            firmware,
            logic,
        }
        .encode_signed(&key)
        .unwrap();
        let delta = make_delta(&base, &update).unwrap();

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../firmware/core/test/host/fixtures");
        for (name, made) in [
            ("base.bin", &base),
            ("update.mfot", &update),
            ("update.mfd1", &delta),
        ] {
            let path = dir.join(name);
            if std::env::var_os("UPDATE_FIXTURES").is_some() {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(&path, made).unwrap();
            }
            let there = std::fs::read(&path).unwrap_or_default();
            assert!(there == *made, "{name} is out of date, see above");
        }
    }
}
