//! Pure-Rust ELF32 RISC-V relocatable object emitter for `device_manifest.o` (`DESIGN.md §2.1`).
//!
//! Emits the equivalent of:
//!
//! ```c
//! const mf_cluster_reg_t g_device_clusters[] = { { 0x0006, "on_off", wrap_on_off }, ... };
//! const uint32_t g_device_cluster_count = N;
//! ```
//!
//! without any C compiler or assembler.

use crate::{cluster_by_id, ClusterDef, LinkerError};

pub(crate) const EM_RISCV: u16 = 243;
/// `EF_RISCV_RVC` with the soft-float `ilp32` ABI (float-ABI bits = 0).
const EF_RISCV_RVC: u32 = 0x1;
const R_RISCV_32: u32 = 1;

pub(crate) const SEC_MANIFEST: &str = ".rodata.device_manifest";
pub(crate) const SEC_MANIFEST_RELA: &str = ".rela.rodata.device_manifest";
pub(crate) const SEC_COUNT: &str = ".rodata.device_manifest.count";
pub(crate) const SEC_STR: &str = ".rodata.device_manifest.str";
pub const SYM_CLUSTERS: &str = "g_device_clusters";
pub const SYM_COUNT: &str = "g_device_cluster_count";
/// `sizeof(mf_cluster_reg_t)` on RV32.
pub const ENTRY_SIZE: usize = 12;

const SHT_PROGBITS: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_RELA: u32 = 4;
const SHF_ALLOC: u32 = 0x2;
const SHF_MERGE: u32 = 0x10;
const SHF_STRINGS: u32 = 0x20;
const SHF_INFO_LINK: u32 = 0x40;
const STB_LOCAL: u8 = 0;
const STB_GLOBAL: u8 = 1;
const STT_NOTYPE: u8 = 0;
const STT_OBJECT: u8 = 1;
const STT_SECTION: u8 = 3;
const SHN_UNDEF: u16 = 0;

// Section header indices (fixed layout).
const IDX_MANIFEST: u16 = 1;
const IDX_RELA: u16 = 2;
const IDX_COUNT: u16 = 3;
const IDX_STR: u16 = 4;
const IDX_SYMTAB: u16 = 5;
const IDX_STRTAB: u16 = 6;
const IDX_SHSTRTAB: u16 = 7;
const SECTION_COUNT: u16 = 8;

/// Deduplicate and validate cluster IDs, returning registry entries sorted by cluster ID.
fn manifest_clusters<I: IntoIterator<Item = u32>>(
    cluster_ids: I,
) -> Result<Vec<&'static ClusterDef>, LinkerError> {
    let mut defs: Vec<&'static ClusterDef> = Vec::new();
    for id in cluster_ids {
        let def = cluster_by_id(id).ok_or(LinkerError::UnknownCluster(id))?;
        if !defs.iter().any(|d| d.id == id) {
            defs.push(def);
        }
    }
    defs.sort_by_key(|d| d.id);
    Ok(defs)
}

#[derive(Default)]
struct StrTab {
    data: Vec<u8>,
}

impl StrTab {
    fn new() -> Self {
        Self { data: vec![0] }
    }

    fn add(&mut self, s: &str) -> u32 {
        let mut needle = s.as_bytes().to_vec();
        needle.push(0);
        if let Some(pos) = self
            .data
            .windows(needle.len())
            .position(|w| w == needle.as_slice())
        {
            return pos as u32;
        }
        let off = self.data.len() as u32;
        self.data.extend_from_slice(s.as_bytes());
        self.data.push(0);
        off
    }
}

struct Sym {
    name: u32,
    value: u32,
    size: u32,
    info: u8,
    shndx: u16,
}

struct Section {
    name: u32,
    ty: u32,
    flags: u32,
    data: Vec<u8>,
    link: u32,
    info: u32,
    align: u32,
    entsize: u32,
}

fn put_u16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn put_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Emit `device_manifest.o` for the given Matter cluster IDs (duplicates are merged).
pub fn emit_device_manifest<I: IntoIterator<Item = u32>>(
    cluster_ids: I,
) -> Result<Vec<u8>, LinkerError> {
    let clusters = manifest_clusters(cluster_ids)?;
    let n = clusters.len();

    // .rodata.device_manifest.str — NUL-terminated slugs.
    let mut names = StrTab { data: Vec::new() };
    let name_offsets: Vec<u32> = clusters.iter().map(|c| names.add(c.slug)).collect();

    // .rodata.device_manifest — cluster_id followed by two zero pointers fixed up by relocations.
    let mut manifest = Vec::with_capacity(n * ENTRY_SIZE);
    for c in &clusters {
        put_u32(&mut manifest, c.id);
        put_u32(&mut manifest, 0);
        put_u32(&mut manifest, 0);
    }
    let count = (n as u32).to_le_bytes().to_vec();

    // Symbol table: locals first (null + the `.str` section symbol), then globals.
    let mut strtab = StrTab::new();
    let mut syms = vec![
        Sym {
            name: 0,
            value: 0,
            size: 0,
            info: 0,
            shndx: SHN_UNDEF,
        },
        Sym {
            name: 0,
            value: 0,
            size: 0,
            info: (STB_LOCAL << 4) | STT_SECTION,
            shndx: IDX_STR,
        },
    ];
    let str_section_sym = 1u32;
    let first_global = syms.len() as u32;
    syms.push(Sym {
        name: strtab.add(SYM_CLUSTERS),
        value: 0,
        size: (n * ENTRY_SIZE) as u32,
        info: (STB_GLOBAL << 4) | STT_OBJECT,
        shndx: IDX_MANIFEST,
    });
    syms.push(Sym {
        name: strtab.add(SYM_COUNT),
        value: 0,
        size: 4,
        info: (STB_GLOBAL << 4) | STT_OBJECT,
        shndx: IDX_COUNT,
    });
    let mut wrap_syms = Vec::with_capacity(n);
    for c in &clusters {
        wrap_syms.push(syms.len() as u32);
        syms.push(Sym {
            name: strtab.add(c.symbol),
            value: 0,
            size: 0,
            info: (STB_GLOBAL << 4) | STT_NOTYPE,
            shndx: SHN_UNDEF,
        });
    }
    let mut symtab = Vec::with_capacity(syms.len() * 16);
    for s in &syms {
        put_u32(&mut symtab, s.name);
        put_u32(&mut symtab, s.value);
        put_u32(&mut symtab, s.size);
        symtab.push(s.info);
        symtab.push(0); // st_other = STV_DEFAULT
        put_u16(&mut symtab, s.shndx);
    }

    // .rela.rodata.device_manifest — name -> .str section symbol + offset, create_fn -> wrap_*.
    let mut rela = Vec::with_capacity(n * 2 * 12);
    for (i, _) in clusters.iter().enumerate() {
        let base = (i * ENTRY_SIZE) as u32;
        put_u32(&mut rela, base + 4);
        put_u32(&mut rela, (str_section_sym << 8) | R_RISCV_32);
        put_u32(&mut rela, name_offsets[i]);
        put_u32(&mut rela, base + 8);
        put_u32(&mut rela, (wrap_syms[i] << 8) | R_RISCV_32);
        put_u32(&mut rela, 0);
    }

    // Section names: longest first so suffixes (`.rodata.device_manifest`, `.strtab`) are shared.
    let mut shstrtab = StrTab::new();
    for n in [
        SEC_MANIFEST_RELA,
        SEC_COUNT,
        SEC_STR,
        ".shstrtab",
        ".symtab",
    ] {
        shstrtab.add(n);
    }
    let shstrtab_name = shstrtab.add(".shstrtab");
    let sections = vec![
        Section {
            name: shstrtab.add(SEC_MANIFEST),
            ty: SHT_PROGBITS,
            flags: SHF_ALLOC,
            data: manifest,
            link: 0,
            info: 0,
            align: 4,
            entsize: 0,
        },
        Section {
            name: shstrtab.add(SEC_MANIFEST_RELA),
            ty: SHT_RELA,
            flags: SHF_INFO_LINK,
            data: rela,
            link: IDX_SYMTAB as u32,
            info: IDX_MANIFEST as u32,
            align: 4,
            entsize: 12,
        },
        Section {
            name: shstrtab.add(SEC_COUNT),
            ty: SHT_PROGBITS,
            flags: SHF_ALLOC,
            data: count,
            link: 0,
            info: 0,
            align: 4,
            entsize: 0,
        },
        Section {
            name: shstrtab.add(SEC_STR),
            ty: SHT_PROGBITS,
            flags: SHF_ALLOC | SHF_MERGE | SHF_STRINGS,
            data: names.data,
            link: 0,
            info: 0,
            align: 1,
            entsize: 1,
        },
        Section {
            name: shstrtab.add(".symtab"),
            ty: SHT_SYMTAB,
            flags: 0,
            data: symtab,
            link: IDX_STRTAB as u32,
            info: first_global,
            align: 4,
            entsize: 16,
        },
        Section {
            name: shstrtab.add(".strtab"),
            ty: SHT_STRTAB,
            flags: 0,
            data: strtab.data,
            link: 0,
            info: 0,
            align: 1,
            entsize: 0,
        },
        Section {
            name: shstrtab_name,
            ty: SHT_STRTAB,
            flags: 0,
            data: shstrtab.data,
            link: 0,
            info: 0,
            align: 1,
            entsize: 0,
        },
    ];
    debug_assert_eq!(sections.len() + 1, SECTION_COUNT as usize);
    debug_assert_eq!(sections[IDX_SHSTRTAB as usize - 1].ty, SHT_STRTAB);
    debug_assert_eq!(sections[IDX_RELA as usize - 1].ty, SHT_RELA);

    // Layout: ELF header, section payloads (aligned), section header table (4-aligned).
    let mut out = vec![0u8; 52];
    let mut offsets = Vec::with_capacity(sections.len());
    for s in &sections {
        let align = s.align.max(1) as usize;
        while !out.len().is_multiple_of(align) {
            out.push(0);
        }
        offsets.push(out.len() as u32);
        out.extend_from_slice(&s.data);
    }
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    let shoff = out.len() as u32;
    out.extend_from_slice(&[0u8; 40]); // SHT_NULL
    for (s, off) in sections.iter().zip(&offsets) {
        put_u32(&mut out, s.name);
        put_u32(&mut out, s.ty);
        put_u32(&mut out, s.flags);
        put_u32(&mut out, 0); // sh_addr
        put_u32(&mut out, *off);
        put_u32(&mut out, s.data.len() as u32);
        put_u32(&mut out, s.link);
        put_u32(&mut out, s.info);
        put_u32(&mut out, s.align);
        put_u32(&mut out, s.entsize);
    }

    let mut eh = Vec::with_capacity(52);
    eh.extend_from_slice(&[
        0x7f, b'E', b'L', b'F', 1, /* ELFCLASS32 */
        1, /* LSB */
        1, /* EV_CURRENT */
        0, /* SYSV */
    ]);
    eh.extend_from_slice(&[0u8; 8]);
    put_u16(&mut eh, 1); // ET_REL
    put_u16(&mut eh, EM_RISCV);
    put_u32(&mut eh, 1); // e_version
    put_u32(&mut eh, 0); // e_entry
    put_u32(&mut eh, 0); // e_phoff
    put_u32(&mut eh, shoff);
    put_u32(&mut eh, EF_RISCV_RVC);
    put_u16(&mut eh, 52); // e_ehsize
    put_u16(&mut eh, 0); // e_phentsize
    put_u16(&mut eh, 0); // e_phnum
    put_u16(&mut eh, 40); // e_shentsize
    put_u16(&mut eh, SECTION_COUNT);
    put_u16(&mut eh, IDX_SHSTRTAB);
    out[..52].copy_from_slice(&eh);
    Ok(out)
}

/// What a linked `firmware.elf` takes of flash and RAM.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ElfSizes {
    pub flash_code: u32,
    /// Read-only data.
    pub flash_data: u32,
    /// Copied from flash at boot.
    pub ram_data: u32,
    /// Zero at boot.
    pub ram_bss: u32,
}

pub fn elf_sizes(elf: &[u8]) -> Result<ElfSizes, LinkerError> {
    const NOBITS: u32 = 8;
    const ALLOC: u32 = 0x2;
    const EXECUTABLE: u32 = 0x4;
    /// Cached flash of the ESP32-C6 and H2.
    const FLASH: std::ops::Range<u32> = 0x4200_0000..0x4400_0000;

    let bytes = |at: usize, len: usize| {
        at.checked_add(len)
            .and_then(|end| elf.get(at..end))
            .ok_or_else(|| LinkerError::Sdk("ld made a damaged ELF file".into()))
    };
    let u16_at = |at: usize| bytes(at, 2).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])));
    let u32_at = |at: usize| bytes(at, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let table = u32_at(0x20)? as usize;
    let (entry, count) = (u16_at(0x2E)?, u16_at(0x30)?);
    let mut sizes = ElfSizes::default();
    for section in (0..count).map(|i| table.saturating_add(i * entry)) {
        let field = |i: usize| u32_at(section.saturating_add(i * 4));
        let (kind, flags, addr, size) = (field(1)?, field(2)?, field(3)?, field(5)?);
        if flags & ALLOC == 0 {
            continue;
        }
        let total = match (FLASH.contains(&addr), kind == NOBITS) {
            // Only reserves addresses
            (true, true) => continue,
            (true, false) if flags & EXECUTABLE != 0 => &mut sizes.flash_code,
            (true, false) => &mut sizes.flash_data,
            (false, true) => &mut sizes.ram_bss,
            (false, false) => &mut sizes.ram_data,
        };
        *total = total.saturating_add(size);
    }
    Ok(sizes)
}
