/** Reads the SDK archives: a tar with regular files and directories only. */

const BLOCK = 512;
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

export async function gunzip(data: Uint8Array): Promise<Uint8Array> {
    const stream = new Blob([data as Uint8Array<ArrayBuffer>]).stream().pipeThrough(new DecompressionStream("gzip"));
    return new Uint8Array(await new Response(stream).arrayBuffer());
}
