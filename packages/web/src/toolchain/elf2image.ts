/**
 * `esptool.py elf2image` (esptool 4.x ESP32FirmwareImage, the tool of espressif/idf:v5.5.3) in TypeScript:
 * linked `firmware.elf` → ESP app image `firmware.bin` for the `ota_0` slot.
 *
 * Fallback for when crates/mf-wasm (`elf_to_esp32_bin`) is not integrated; verified byte-for-byte against
 * esptool by scripts/verify-wasm-tools.ts. ESP32-C6 and ESP32-C3 only.
 */

import { parseElf32 } from "./elf.ts";

export interface Elf2ImageOptions {
    chip: "esp32c6" | "esp32h2" | "esp32c3";
    flashMode: "qio" | "qout" | "dio" | "dout";
    flashFreq: string;
    flashSize: string;
    /** Where the ELF SHA-256 goes (`--elf-sha256-offset`, 0xb0 for IDF apps). */
    elfSha256Offset?: number;
    minRevFull?: number;
    maxRevFull?: number;
}

/** `sdk-manifest.json` `elf2image.args` (`["--flash_mode","dio","--flash_freq","80m",...]`) → options. */
export function elf2imageOptionsFromArgs(chip: Elf2ImageOptions["chip"], args: readonly string[]): Elf2ImageOptions {
    const opt = (name: string) => {
        const i = args.findIndex(a => a.replace(/_/g, "-") === `--${name}`);
        return i >= 0 ? args[i + 1] : undefined;
    };
    const num = (s: string | undefined) => (s === undefined ? undefined : Number(s));
    return {
        chip,
        flashMode: (opt("flash-mode") ?? "dio") as Elf2ImageOptions["flashMode"],
        flashFreq: opt("flash-freq") ?? "80m",
        flashSize: opt("flash-size") ?? "4MB",
        elfSha256Offset: num(opt("elf-sha256-offset")),
        minRevFull: num(opt("min-rev-full")),
        maxRevFull: num(opt("max-rev-full")),
    };
}

interface ChipDef {
    imageChipId: number;
    irom: [number, number];
    drom: [number, number];
    memoryMap: [number, number, string][];
    flashFreq: Record<string, number>;
}

const CHIPS: Record<Elf2ImageOptions["chip"], ChipDef> = {
    esp32c6: {
        imageChipId: 13,
        irom: [0x42000000, 0x42800000],
        drom: [0x42800000, 0x43000000],
        memoryMap: [
            [0x00000000, 0x00010000, "PADDING"],
            [0x42000000, 0x43000000, "DROM"],
            [0x40800000, 0x40880000, "DRAM"],
            [0x40800000, 0x40880000, "BYTE_ACCESSIBLE"],
            [0x4004ac00, 0x40050000, "DROM_MASK"],
            [0x40000000, 0x4004ac00, "IROM_MASK"],
            [0x42000000, 0x43000000, "IROM"],
            [0x40800000, 0x40880000, "IRAM"],
            [0x50000000, 0x50004000, "RTC_IRAM"],
            [0x50000000, 0x50004000, "RTC_DRAM"],
            [0x600fe000, 0x60100000, "MEM_INTERNAL2"],
        ],
        // "80m" encodes as 0 on the C6 (ROM MSPI divider workaround)
        flashFreq: { "80m": 0x0, "40m": 0x0, "20m": 0x2 },
    },
    // ESP32H2ROM inherits the whole ESP32C6ROM memory map; only the chip id and the SPI flash frequency encoding differ
    esp32h2: {
        imageChipId: 16,
        irom: [0x42000000, 0x42800000],
        drom: [0x42800000, 0x43000000],
        memoryMap: [
            [0x00000000, 0x00010000, "PADDING"],
            [0x42000000, 0x43000000, "DROM"],
            [0x40800000, 0x40880000, "DRAM"],
            [0x40800000, 0x40880000, "BYTE_ACCESSIBLE"],
            [0x4004ac00, 0x40050000, "DROM_MASK"],
            [0x40000000, 0x4004ac00, "IROM_MASK"],
            [0x42000000, 0x43000000, "IROM"],
            [0x40800000, 0x40880000, "IRAM"],
            [0x50000000, 0x50004000, "RTC_IRAM"],
            [0x50000000, 0x50004000, "RTC_DRAM"],
            [0x600fe000, 0x60100000, "MEM_INTERNAL2"],
        ],
        // IDF encodes the default 64 MHz as "48m" (header nibble 0xF)
        flashFreq: { "48m": 0xf, "24m": 0x0, "16m": 0x1, "12m": 0x2 },
    },
    esp32c3: {
        imageChipId: 5,
        irom: [0x42000000, 0x42800000],
        drom: [0x3c000000, 0x3c800000],
        memoryMap: [
            [0x00000000, 0x00010000, "PADDING"],
            [0x3c000000, 0x3c800000, "DROM"],
            [0x3fc80000, 0x3fce0000, "DRAM"],
            [0x3fc88000, 0x3fd00000, "BYTE_ACCESSIBLE"],
            [0x3ff00000, 0x3ff20000, "DROM_MASK"],
            [0x40000000, 0x40060000, "IROM_MASK"],
            [0x42000000, 0x42800000, "IROM"],
            [0x4037c000, 0x403e0000, "IRAM"],
            [0x50000000, 0x50002000, "RTC_IRAM"],
            [0x50000000, 0x50002000, "RTC_DRAM"],
            [0x600fe000, 0x60100000, "MEM_INTERNAL2"],
        ],
        flashFreq: { "80m": 0xf, "40m": 0x0, "26m": 0x1, "20m": 0x2 },
    },
};

const FLASH_MODES = { qio: 0, qout: 1, dio: 2, dout: 3 } as const;
const FLASH_SIZES: Record<string, number> = {
    "1MB": 0x00,
    "2MB": 0x10,
    "4MB": 0x20,
    "8MB": 0x30,
    "16MB": 0x40,
    "32MB": 0x50,
    "64MB": 0x60,
    "128MB": 0x70,
};
const ESP_IMAGE_MAGIC = 0xe9;
const ESP_CHECKSUM_MAGIC = 0xef;
const WP_PIN_DISABLED = 0xee;
const SEG_HEADER_LEN = 8;
const APP_DESC_MAGIC = 0xabcd5432;
const PROG_SEC_TYPES = new Set([0x01, 0x0e, 0x0f, 0x10]); // PROGBITS, INIT_ARRAY, FINI_ARRAY, PREINIT_ARRAY
const MMU_PAGE_SIZES = [8192, 16384, 32768, 65536];

interface Segment {
    name: string;
    addr: number;
    data: Uint8Array;
}

function concat(a: Uint8Array, b: Uint8Array): Uint8Array {
    const out = new Uint8Array(a.length + b.length);
    out.set(a);
    out.set(b, a.length);
    return out;
}

function padTo4(data: Uint8Array): Uint8Array {
    return data.length % 4 ? concat(data, new Uint8Array(4 - (data.length % 4))) : data;
}

class Writer {
    buf = new Uint8Array(1 << 20);
    pos = 0;

    reserve(n: number) {
        if (this.pos + n > this.buf.length) {
            let size = this.buf.length * 2;
            while (size < this.pos + n) {
                size *= 2;
            }
            const next = new Uint8Array(size);
            next.set(this.buf.subarray(0, this.pos));
            this.buf = next;
        }
    }

    bytes(data: Uint8Array) {
        this.reserve(data.length);
        this.buf.set(data, this.pos);
        this.pos += data.length;
    }

    u32(v: number) {
        this.reserve(4);
        new DataView(this.buf.buffer).setUint32(this.pos, v >>> 0, true);
        this.pos += 4;
    }

    u8(v: number) {
        this.reserve(1);
        this.buf[this.pos++] = v;
    }

    result() {
        return this.buf.slice(0, this.pos);
    }
}

export async function sha256(data: Uint8Array): Promise<Uint8Array> {
    return new Uint8Array(await crypto.subtle.digest("SHA-256", data as Uint8Array<ArrayBuffer>));
}

export async function elf2image(elfBytes: Uint8Array, options: Elf2ImageOptions): Promise<Uint8Array> {
    const chip = CHIPS[options.chip];
    const elf = parseElf32(elfBytes);
    const isFlash = (addr: number) => (addr >= chip.irom[0] && addr < chip.irom[1]) || (addr >= chip.drom[0] && addr < chip.drom[1]);
    const memTypes = (addr: number) => chip.memoryMap.filter(([lo, hi]) => lo <= addr && addr < hi).map(m => m[2]).join(",");

    // ELFFile._read_sections: allocated program sections with an address, in ELF order, 4-byte padded
    const sections: Segment[] = elf.sections
        .filter(s => s.addr !== 0 && s.size !== 0 && PROG_SEC_TYPES.has(s.type))
        .map(s => ({ name: s.name, addr: s.addr, data: padTo4(s.data) }));

    // MMU page size: from the app description (IDF >= 5.4), else inferred from its address
    let iromAlign = 65536;
    const appdesc = sections.find(s => s.name.includes(".flash.appdesc"));
    if (appdesc && isFlash(appdesc.addr) && (options.chip === "esp32c6" || options.chip === "esp32h2")) {
        const view = new DataView(appdesc.data.buffer, appdesc.data.byteOffset, appdesc.data.byteLength);
        if (appdesc.data.length >= 256 && view.getUint32(0, true) === APP_DESC_MAGIC) {
            const log2 = appdesc.data[180];
            if (log2) {
                iromAlign = 2 ** log2;
            } else {
                iromAlign = [...MMU_PAGE_SIZES].reverse().find(size => (appdesc.addr - 24 - 8) % size === 0) ?? iromAlign;
            }
        }
    }
    const elfSha256Offset =
        options.elfSha256Offset ?? (appdesc && isFlash(appdesc.addr) ? 0xb0 : 0);
    const elfSha = elfSha256Offset ? await sha256(elfBytes) : undefined;

    // merge_adjacent_segments (on ELF order, walking backwards)
    const merged: Segment[] = [];
    for (let i = sections.length - 1; i > 0; i--) {
        const elem = sections[i - 1];
        const next = sections[i];
        if (memTypes(elem.addr) === memTypes(next.addr) && next.addr === elem.addr + elem.data.length) {
            elem.data = concat(elem.data, next.data);
        } else {
            merged.unshift(next);
        }
    }
    if (sections.length) {
        merged.unshift(sections[0]);
    }
    if (merged.length > 16) {
        throw new Error(`invalid segment count ${merged.length} (max 16): linker script problem`);
    }

    const byAddr = [...merged].sort((a, b) => a.addr - b.addr);
    const flashSegs = byAddr.filter(s => isFlash(s.addr)).map(s => ({ ...s }));
    const ramSegs = byAddr.filter(s => !isFlash(s.addr)).map(s => ({ ...s }));
    const appdescIdx = flashSegs.findIndex(s => s.name === ".flash.appdesc");
    if (appdescIdx > 0) {
        flashSegs.unshift(...flashSegs.splice(appdescIdx, 1));
    }
    for (let i = 1; i < flashSegs.length; i++) {
        if (Math.floor(flashSegs[i].addr / iromAlign) === Math.floor(flashSegs[i - 1].addr / iromAlign)) {
            throw new Error(`flash segments at 0x${flashSegs[i - 1].addr.toString(16)} and 0x${flashSegs[i].addr.toString(16)} share an MMU page`);
        }
    }

    const w = new Writer();
    const flashSize = FLASH_SIZES[options.flashSize];
    const flashFreq = chip.flashFreq[options.flashFreq];
    if (flashSize === undefined || flashFreq === undefined) {
        throw new Error(`unsupported flash size/frequency ${options.flashSize}/${options.flashFreq} for ${options.chip}`);
    }
    // common header (segment count patched at the end) + extended header
    w.bytes(new Uint8Array([ESP_IMAGE_MAGIC, 0, FLASH_MODES[options.flashMode], flashSize + flashFreq]));
    w.u32(elf.entry);
    // "<BBBBHBHH" + 4 reserved + hash_appended: wp_pin, SPI drive strengths, chip_id, min_rev, min/max_rev_full
    const ext = new DataView(new ArrayBuffer(16));
    ext.setUint8(0, WP_PIN_DISABLED);
    ext.setUint16(4, chip.imageChipId, true);
    ext.setUint16(7, options.minRevFull ?? 0, true);
    ext.setUint16(9, options.maxRevFull ?? 0xffff, true);
    ext.setUint8(15, 1);
    w.bytes(new Uint8Array(ext.buffer));

    let checksum = ESP_CHECKSUM_MAGIC;
    let total = 0;
    const saveSegment = (seg: Segment) => {
        let data = seg.data;
        if (elfSha && elfSha256Offset >= w.pos && elfSha256Offset < w.pos + data.length) {
            const at = elfSha256Offset - w.pos - SEG_HEADER_LEN;
            if (at < 0 || at + 32 > data.length) {
                throw new Error("cannot place the ELF SHA-256 on a segment boundary");
            }
            if (data.subarray(at, at + 32).some(b => b !== 0)) {
                throw new Error(`app description at 0x${elfSha256Offset.toString(16)} is not zero: refusing to overwrite`);
            }
            data = data.slice();
            data.set(elfSha, at);
        }
        if (data.length & 3) {
            throw new Error(`segment ${seg.name} length 0x${data.length.toString(16)} is not a multiple of 4`);
        }
        w.u32(seg.addr);
        w.u32(data.length);
        w.bytes(data);
        for (const b of data) {
            checksum ^= b;
        }
        total++;
    };
    const alignmentNeeded = (seg: Segment) => {
        const alignPast = (seg.addr % iromAlign) - SEG_HEADER_LEN;
        let pad = iromAlign - (w.pos % iromAlign) + alignPast;
        if (pad === 0 || pad === iromAlign) {
            return 0;
        }
        pad -= SEG_HEADER_LEN;
        return pad < 0 ? pad + iromAlign : pad;
    };

    // place every flash segment on an MMU-page-aligned file offset, filling the gaps with RAM segment chunks
    while (flashSegs.length) {
        const seg = flashSegs[0];
        const pad = alignmentNeeded(seg);
        if (pad > 0) {
            if (ramSegs.length && pad > SEG_HEADER_LEN) {
                const ram = ramSegs[0];
                saveSegment({ name: ram.name, addr: ram.addr, data: ram.data.subarray(0, pad) });
                ram.data = ram.data.subarray(pad);
                ram.addr += pad;
                if (!ram.data.length) {
                    ramSegs.shift();
                }
            } else {
                saveSegment({ name: seg.name, addr: 0, data: new Uint8Array(pad) });
            }
        } else {
            saveSegment(seg);
            flashSegs.shift();
        }
    }
    for (const seg of ramSegs) {
        saveSegment(seg);
    }

    // checksum in the last byte of a 16-byte aligned block
    const align = 16 - (w.pos % 16);
    w.bytes(new Uint8Array(align - 1));
    w.u8(checksum);
    const image = w.result();
    image[1] = total;
    return concat(image, await sha256(image));
}
