/**
 * Read-only ELF32 little-endian parser: sections, program headers and symbols of the linked `firmware.elf`
 * (size report, elf2image fallback, verification against the native linker).
 */

export const SHT_PROGBITS = 1;
export const SHT_SYMTAB = 2;
export const SHT_NOBITS = 8;
export const SHF_WRITE = 0x1;
export const SHF_ALLOC = 0x2;
export const SHF_EXECINSTR = 0x4;
export const PT_LOAD = 1;

export interface ElfSection {
    index: number;
    name: string;
    type: number;
    flags: number;
    addr: number;
    offset: number;
    size: number;
    link: number;
    align: number;
    entsize: number;
    /** File contents (empty for SHT_NOBITS). */
    data: Uint8Array;
}

export interface ElfSegment {
    type: number;
    offset: number;
    vaddr: number;
    paddr: number;
    filesz: number;
    memsz: number;
    flags: number;
}

export interface ElfSymbol {
    name: string;
    value: number;
    size: number;
    info: number;
    shndx: number;
}

export interface Elf32 {
    machine: number;
    type: number;
    flags: number;
    entry: number;
    sections: ElfSection[];
    segments: ElfSegment[];
    symbols(): ElfSymbol[];
}

function cstr(bytes: Uint8Array, offset: number): string {
    let end = offset;
    while (end < bytes.length && bytes[end] !== 0) {
        end++;
    }
    return new TextDecoder().decode(bytes.subarray(offset, end));
}

export function parseElf32(bytes: Uint8Array): Elf32 {
    if (bytes.length < 52 || bytes[0] !== 0x7f || bytes[1] !== 0x45 || bytes[2] !== 0x4c || bytes[3] !== 0x46) {
        throw new Error("not an ELF file");
    }
    if (bytes[4] !== 1 || bytes[5] !== 1) {
        throw new Error("expected a 32-bit little-endian ELF");
    }
    const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const type = v.getUint16(16, true);
    const machine = v.getUint16(18, true);
    const entry = v.getUint32(24, true);
    const phoff = v.getUint32(28, true);
    const shoff = v.getUint32(32, true);
    const flags = v.getUint32(36, true);
    const phentsize = v.getUint16(42, true);
    const phnum = v.getUint16(44, true);
    const shentsize = v.getUint16(46, true);
    const shnum = v.getUint16(48, true);
    const shstrndx = v.getUint16(50, true);

    const raw = [];
    for (let i = 0; i < shnum; i++) {
        const o = shoff + i * shentsize;
        raw.push({
            nameOff: v.getUint32(o, true),
            type: v.getUint32(o + 4, true),
            flags: v.getUint32(o + 8, true),
            addr: v.getUint32(o + 12, true),
            offset: v.getUint32(o + 16, true),
            size: v.getUint32(o + 20, true),
            link: v.getUint32(o + 24, true),
            align: v.getUint32(o + 32, true),
            entsize: v.getUint32(o + 36, true),
        });
    }
    const shstr = raw[shstrndx];
    const names = shstr ? bytes.subarray(shstr.offset, shstr.offset + shstr.size) : new Uint8Array();
    const sections: ElfSection[] = raw.map((s, index) => ({
        index,
        name: cstr(names, s.nameOff),
        type: s.type,
        flags: s.flags,
        addr: s.addr,
        offset: s.offset,
        size: s.size,
        link: s.link,
        align: s.align,
        entsize: s.entsize,
        data: s.type === SHT_NOBITS ? new Uint8Array() : bytes.subarray(s.offset, s.offset + s.size),
    }));

    const segments: ElfSegment[] = [];
    for (let i = 0; i < phnum; i++) {
        const o = phoff + i * phentsize;
        segments.push({
            type: v.getUint32(o, true),
            offset: v.getUint32(o + 4, true),
            vaddr: v.getUint32(o + 8, true),
            paddr: v.getUint32(o + 12, true),
            filesz: v.getUint32(o + 16, true),
            memsz: v.getUint32(o + 20, true),
            flags: v.getUint32(o + 24, true),
        });
    }

    const symbols = (): ElfSymbol[] => {
        const symtab = sections.find(s => s.type === SHT_SYMTAB);
        if (!symtab) {
            return [];
        }
        const strtab = sections[symtab.link]?.data ?? new Uint8Array();
        const out: ElfSymbol[] = [];
        for (let o = symtab.offset; o + 16 <= symtab.offset + symtab.size; o += 16) {
            out.push({
                name: cstr(strtab, v.getUint32(o, true)),
                value: v.getUint32(o + 4, true),
                size: v.getUint32(o + 8, true),
                info: bytes[o + 12],
                shndx: v.getUint16(o + 14, true),
            });
        }
        return out;
    };

    return { machine, type, flags, entry, sections, segments, symbols };
}

export interface ElfSizeReport {
    /** Flash-resident bytes: .text-like (executable) + read-only data sections. */
    flashCode: number;
    flashData: number;
    /** Initialized RAM (copied from flash at boot) and zero-initialized RAM. */
    ramData: number;
    ramBss: number;
}

/** ESP32-C6 / ESP32-H2 address map (identical): 0x42000000.. IROM/DROM (flash cache), 0x40800000.. HP SRAM. */
export function elfSizeReport(elf: Elf32): ElfSizeReport {
    const report: ElfSizeReport = { flashCode: 0, flashData: 0, ramData: 0, ramBss: 0 };
    for (const s of elf.sections) {
        if (!(s.flags & SHF_ALLOC) || s.size === 0) {
            continue;
        }
        const inFlash = s.addr >= 0x42000000 && s.addr < 0x44000000;
        if (inFlash) {
            if (s.type === SHT_NOBITS) {
                continue;
            }
            if (s.flags & SHF_EXECINSTR) {
                report.flashCode += s.size;
            } else {
                report.flashData += s.size;
            }
        } else if (s.type === SHT_NOBITS) {
            report.ramBss += s.size;
        } else {
            report.ramData += s.size;
        }
    }
    return report;
}
