use object::elf;
use object::read::elf::{ElfFile32, FileHeader, SectionHeader};
use object::{
    Endianness, Object, ObjectSection, ObjectSymbol, RelocationFlags, RelocationTarget,
    SectionFlags, SectionKind, SymbolKind, SymbolScope, SymbolSection,
};

use crate::*;

struct Parsed<'a> {
    file: ElfFile32<'a, Endianness>,
}

fn parse(bytes: &[u8]) -> Parsed<'_> {
    Parsed {
        file: ElfFile32::parse(bytes).expect("valid ELF32"),
    }
}

fn section_bytes<'a>(p: &'a Parsed<'a>, name: &str) -> &'a [u8] {
    p.file
        .section_by_name(name)
        .unwrap_or_else(|| panic!("missing {name}"))
        .data()
        .unwrap()
}

/// Validate every structural invariant of a manifest object and return (cluster_id, name, wrap symbol) triples.
fn check_manifest(bytes: &[u8]) -> Vec<(u32, String, String)> {
    let p = parse(bytes);
    let f = &p.file;

    // ELF header.
    let hdr = f.elf_header();
    let e = Endianness::Little;
    assert_eq!(hdr.e_ident().class, elf::ELFCLASS32);
    assert_eq!(hdr.e_ident().data, elf::ELFDATA2LSB);
    assert_eq!(hdr.e_type(e), elf::ET_REL);
    assert_eq!(hdr.e_machine(e), elf::EM_RISCV);
    assert_eq!(hdr.e_machine(e), EM_RISCV);
    assert_eq!(hdr.e_flags(e), 1, "EF_RISCV_RVC + soft-float ilp32");
    assert_eq!(
        hdr.e_flags(e) & elf::EF_RISCV_FLOAT_ABI,
        elf::EF_RISCV_FLOAT_ABI_SOFT
    );
    assert_ne!(hdr.e_flags(e) & elf::EF_RISCV_RVC, 0);
    assert!(!f.is_64());
    assert!(f.is_little_endian());
    assert_eq!(f.architecture(), object::Architecture::Riscv32);

    // Sections.
    let names: Vec<String> = f
        .sections()
        .map(|s| s.name().unwrap().to_string())
        .collect();
    for want in [
        SEC_MANIFEST,
        SEC_MANIFEST_RELA,
        SEC_COUNT,
        SEC_STR,
        ".symtab",
        ".strtab",
        ".shstrtab",
    ] {
        assert!(
            names.iter().any(|n| n == want),
            "missing section {want}: {names:?}"
        );
    }
    let manifest = f.section_by_name(SEC_MANIFEST).unwrap();
    assert_eq!(manifest.kind(), SectionKind::ReadOnlyData);
    assert_eq!(manifest.align(), 4);
    match manifest.flags() {
        SectionFlags::Elf { sh_flags } => {
            assert_eq!(sh_flags as u32 & elf::SHF_ALLOC, elf::SHF_ALLOC)
        }
        other => panic!("{other:?}"),
    }
    let str_sec = f.section_by_name(SEC_STR).unwrap();
    match str_sec.flags() {
        SectionFlags::Elf { sh_flags } => {
            assert_eq!(
                sh_flags as u32,
                elf::SHF_ALLOC | elf::SHF_MERGE | elf::SHF_STRINGS
            )
        }
        other => panic!("{other:?}"),
    }
    let rela_hdr = f
        .elf_section_table()
        .iter()
        .find(|s| f.elf_section_table().section_name(e, s).unwrap() == SEC_MANIFEST_RELA.as_bytes())
        .unwrap();
    assert_eq!(rela_hdr.sh_type(e), elf::SHT_RELA);
    assert_eq!(rela_hdr.sh_entsize(e), 12);
    assert_eq!(
        rela_hdr.sh_info(e) as usize,
        manifest.index().0,
        "rela applies to .rodata.device_manifest"
    );

    let count_data = section_bytes(&p, SEC_COUNT);
    assert_eq!(count_data.len(), 4);
    let n = u32::from_le_bytes(count_data.try_into().unwrap()) as usize;
    let data = section_bytes(&p, SEC_MANIFEST);
    assert_eq!(data.len(), n * ENTRY_SIZE);
    let strs = section_bytes(&p, SEC_STR);

    // Symbols.
    let clusters_sym = f.symbol_by_name(SYM_CLUSTERS).expect("g_device_clusters");
    assert_eq!(
        clusters_sym.scope(),
        SymbolScope::Dynamic,
        "global, default visibility"
    );
    assert!(clusters_sym.is_global() && clusters_sym.is_definition());
    assert_eq!(clusters_sym.kind(), SymbolKind::Data);
    assert_eq!(
        clusters_sym.section(),
        SymbolSection::Section(manifest.index())
    );
    assert_eq!(clusters_sym.size() as usize, n * ENTRY_SIZE);
    let count_sym = f.symbol_by_name(SYM_COUNT).expect("g_device_cluster_count");
    assert!(count_sym.is_global() && count_sym.is_definition());
    assert_eq!(count_sym.size(), 4);
    assert_eq!(
        count_sym.section(),
        SymbolSection::Section(f.section_by_name(SEC_COUNT).unwrap().index())
    );
    let undefined: Vec<String> = f
        .symbols()
        .filter(|s| s.is_undefined() && !s.name().unwrap().is_empty())
        .map(|s| s.name().unwrap().into())
        .collect();
    assert_eq!(
        undefined.len(),
        n,
        "one undefined wrap_* per cluster: {undefined:?}"
    );
    for u in &undefined {
        assert!(u.starts_with("wrap_"), "{u}");
        assert!(f.symbol_by_name(u).unwrap().is_global());
    }
    // Locals precede globals (sh_info of .symtab = first global).
    let symtab = f.elf_symbol_table();
    let mut seen_global = false;
    for s in symtab.iter() {
        let bind = s.st_bind();
        if bind == elf::STB_GLOBAL {
            seen_global = true;
        } else {
            assert!(!seen_global, "local symbol after a global");
        }
    }

    // Relocations: exactly two R_RISCV_32 per entry, at +4 (name) and +8 (create_fn).
    let relocs: Vec<(u64, object::Relocation)> = manifest.relocations().collect();
    assert_eq!(relocs.len(), 2 * n);
    let mut out = Vec::new();
    for i in 0..n {
        let base = (i * ENTRY_SIZE) as u64;
        let id = u32::from_le_bytes(data[i * 12..i * 12 + 4].try_into().unwrap());
        assert_eq!(
            &data[i * 12 + 4..i * 12 + 12],
            &[0u8; 8],
            "pointers are filled by relocations"
        );
        let name_rel = relocs
            .iter()
            .find(|(o, _)| *o == base + 4)
            .map(|(_, r)| r)
            .expect("name reloc");
        let fn_rel = relocs
            .iter()
            .find(|(o, _)| *o == base + 8)
            .map(|(_, r)| r)
            .expect("create_fn reloc");
        for r in [name_rel, fn_rel] {
            assert_eq!(
                r.flags(),
                RelocationFlags::Elf {
                    r_type: elf::R_RISCV_32
                }
            );
            assert_eq!(r.size(), 32);
            assert!(!r.has_implicit_addend());
        }
        let name = match name_rel.target() {
            RelocationTarget::Symbol(idx) => {
                let s = f.symbol_by_index(idx).unwrap();
                assert_eq!(s.kind(), SymbolKind::Section);
                assert_eq!(s.section(), SymbolSection::Section(str_sec.index()));
                let off = name_rel.addend() as usize;
                let end = off + strs[off..].iter().position(|&b| b == 0).unwrap();
                String::from_utf8(strs[off..end].to_vec()).unwrap()
            }
            t => panic!("{t:?}"),
        };
        let wrap = match fn_rel.target() {
            RelocationTarget::Symbol(idx) => {
                let s = f.symbol_by_index(idx).unwrap();
                assert!(s.is_undefined());
                assert_eq!(fn_rel.addend(), 0);
                s.name().unwrap().to_string()
            }
            t => panic!("{t:?}"),
        };
        let def = cluster_by_id(id).expect("canonical cluster");
        assert_eq!(def.slug, name);
        assert_eq!(def.symbol, wrap);
        out.push((id, name, wrap));
    }
    let ids: Vec<u32> = out.iter().map(|t| t.0).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(ids, sorted, "entries sorted by cluster id and unique");
    out
}

#[test]
fn zero_clusters() {
    let obj = emit_device_manifest([]).unwrap();
    let entries = check_manifest(&obj);
    assert!(entries.is_empty());
    let p = parse(&obj);
    assert_eq!(section_bytes(&p, SEC_COUNT), &[0, 0, 0, 0]);
    assert!(section_bytes(&p, SEC_MANIFEST).is_empty());
}

#[test]
fn two_clusters() {
    let obj = emit_device_manifest([0x0402, 0x0006]).unwrap();
    let entries = check_manifest(&obj);
    assert_eq!(
        entries,
        vec![
            (0x0006, "on_off".to_string(), "wrap_on_off".to_string()),
            (
                0x0402,
                "temperature_measurement".to_string(),
                "wrap_temp_sensor".to_string()
            ),
        ]
    );
}

#[test]
fn four_duplicate_on_off_endpoints_collapse_to_one_entry() {
    let obj = emit_device_manifest([6, 6, 6, 6]).unwrap();
    let entries = check_manifest(&obj);
    assert_eq!(
        entries,
        vec![(6, "on_off".to_string(), "wrap_on_off".to_string())]
    );
    let p = parse(&obj);
    assert_eq!(
        p.file
            .symbols()
            .filter(|s| s.name() == Ok("wrap_on_off"))
            .count(),
        1
    );
}

#[test]
fn all_twelve_clusters() {
    let obj = emit_device_manifest(CLUSTERS.iter().map(|c| c.id)).unwrap();
    let entries = check_manifest(&obj);
    assert_eq!(entries.len(), 12);
    for c in &CLUSTERS {
        assert!(
            entries
                .iter()
                .any(|(id, name, sym)| *id == c.id && name == c.slug && sym == c.symbol),
            "{c:?}"
        );
    }
    // DESIGN.md budgets ~700–1,600 B; all 12 clusters land at ~1.6 KB.
    assert!(obj.len() < 1_700, "manifest object is {} bytes", obj.len());
}

#[test]
fn output_is_deterministic() {
    assert_eq!(
        emit_device_manifest([8, 6, 0x300]).unwrap(),
        emit_device_manifest([0x300, 8, 6]).unwrap()
    );
}

#[test]
fn unknown_cluster_is_rejected() {
    let err = emit_device_manifest([6, 0x1234]).unwrap_err();
    assert!(matches!(err, LinkerError::UnknownCluster(0x1234)));
    assert!(err.to_string().contains("on_off"));
}

#[test]
fn registry_is_consistent() {
    assert_eq!(CLUSTERS.len(), 12);
    for c in &CLUSTERS {
        assert_eq!(cluster_by_slug(c.slug), Some(c));
        assert_eq!(cluster_by_id(c.id), Some(c));
        assert!(c.symbol.starts_with("wrap_"));
    }
}

#[test]
fn cluster_mask_follows_registry_order() {
    assert_eq!(cluster_mask([]).unwrap(), 0);
    assert_eq!(cluster_mask([0x0402]).unwrap(), 1);
    assert_eq!(cluster_mask([0x0006, 0x0008, 0x0006]).unwrap(), 0b11000);
    assert_eq!(cluster_mask(CLUSTERS.iter().map(|c| c.id)).unwrap(), 0xFFF);
    assert!(matches!(
        cluster_mask([0x1234]),
        Err(LinkerError::UnknownCluster(0x1234))
    ));
    let slugs: Vec<&str> = clusters_in_mask(0b11000).map(|c| c.slug).collect();
    assert_eq!(slugs, ["on_off", "level_control"]);
}
