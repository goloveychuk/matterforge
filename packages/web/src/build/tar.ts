/**
 * Minimal POSIX ustar reader/writer for the prebuilt SDK archives (`/sdks/<target>.tar.gz`): regular files and
 * directories only, `prefix` + `name` paths up to 255 bytes, gzip via the platform CompressionStream.
 */

const BLOCK = 512;
const enc = new TextEncoder();
const dec = new TextDecoder();

function readString(block: Uint8Array, offset: number, length: number): string {
    const field = block.subarray(offset, offset + length);
    const end = field.indexOf(0);
    return dec.decode(end < 0 ? field : field.subarray(0, end));
}

function readOctal(block: Uint8Array, offset: number, length: number): number {
    const text = readString(block, offset, length).trim();
    return text ? parseInt(text, 8) : 0;
}

/** Parses an uncompressed tar archive into SDK-relative path → bytes (views into `tar`, no copies). */
export function untar(tar: Uint8Array): Map<string, Uint8Array> {
    const files = new Map<string, Uint8Array>();
    let offset = 0;
    let longName: string | undefined;
    while (offset + BLOCK <= tar.length) {
        const header = tar.subarray(offset, offset + BLOCK);
        if (header.every(b => b === 0)) {
            break;
        }
        const size = readOctal(header, 124, 12);
        const type = String.fromCharCode(header[156] || 0x30);
        const prefix = readString(header, 345, 155);
        let name = readString(header, 0, 100);
        name = prefix ? `${prefix}/${name}` : name;
        const dataStart = offset + BLOCK;
        const data = tar.subarray(dataStart, dataStart + size);
        offset = dataStart + Math.ceil(size / BLOCK) * BLOCK;

        if (type === "L") {
            // GNU long name: the next entry's name is this entry's payload
            longName = readString(data, 0, data.length);
            continue;
        }
        if (type === "x" || type === "g") {
            continue; // pax headers: paths here are ustar-safe
        }
        const path = (longName ?? name).replace(/^\.\//, "");
        longName = undefined;
        if ((type === "0" || type === "\0" || type === "7") && path && !path.endsWith("/")) {
            files.set(path, data);
        }
    }
    return files;
}

function writeString(block: Uint8Array, offset: number, length: number, value: string) {
    const bytes = enc.encode(value);
    if (bytes.length > length) {
        throw new Error(`tar: "${value}" does not fit in ${length} bytes`);
    }
    block.set(bytes, offset);
}

function writeOctal(block: Uint8Array, offset: number, length: number, value: number) {
    writeString(block, offset, length, value.toString(8).padStart(length - 1, "0"));
}

function splitPath(path: string): [prefix: string, name: string] {
    if (enc.encode(path).length <= 100) {
        return ["", path];
    }
    for (let i = path.indexOf("/"); i >= 0; i = path.indexOf("/", i + 1)) {
        const prefix = path.slice(0, i);
        const name = path.slice(i + 1);
        if (enc.encode(prefix).length <= 155 && enc.encode(name).length <= 100) {
            return [prefix, name];
        }
    }
    throw new Error(`tar: path too long for ustar: ${path}`);
}

/** Deterministic ustar archive (sorted paths, mtime 0, mode 0644, uid/gid 0). */
export function tar(files: Iterable<[string, Uint8Array]>): Uint8Array {
    const entries = [...files].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    const total = entries.reduce((n, [, d]) => n + BLOCK + Math.ceil(d.length / BLOCK) * BLOCK, 0) + 2 * BLOCK;
    const out = new Uint8Array(total);
    let offset = 0;
    for (const [path, data] of entries) {
        const header = out.subarray(offset, offset + BLOCK);
        const [prefix, name] = splitPath(path);
        writeString(header, 0, 100, name);
        writeOctal(header, 100, 8, 0o644);
        writeOctal(header, 108, 8, 0);
        writeOctal(header, 116, 8, 0);
        writeOctal(header, 124, 12, data.length);
        writeOctal(header, 136, 12, 0);
        header.fill(0x20, 148, 156); // checksum field counts as spaces
        header[156] = 0x30; // regular file
        writeString(header, 257, 6, "ustar");
        writeString(header, 263, 2, "00");
        writeString(header, 345, 155, prefix);
        const sum = header.reduce((s, b) => s + b, 0);
        writeString(header, 148, 8, `${sum.toString(8).padStart(6, "0")}\0 `);
        out.set(data, offset + BLOCK);
        offset += BLOCK + Math.ceil(data.length / BLOCK) * BLOCK;
    }
    return out;
}

async function pipe(data: Uint8Array, transform: GenericTransformStream): Promise<Uint8Array> {
    const stream = new Blob([data as Uint8Array<ArrayBuffer>]).stream().pipeThrough(transform);
    return new Uint8Array(await new Response(stream).arrayBuffer());
}

export function gunzip(data: Uint8Array): Promise<Uint8Array> {
    return pipe(data, new DecompressionStream("gzip"));
}

export function gzip(data: Uint8Array): Promise<Uint8Array> {
    return pipe(data, new CompressionStream("gzip"));
}
