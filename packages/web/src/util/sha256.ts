/** SHA-256. WebCrypto is only there on https:// and localhost, and Home Assistant is mostly opened over plain http://. */

const K = new Uint32Array(64);
const H = new Uint32Array(8);

/** The first 32 bits of the fractional parts of the roots of the first primes. */
for (let n = 2, count = 0; count < 64; n++) {
    let prime = true;
    for (let d = 2; d * d <= n; d++) {
        if (n % d === 0) {
            prime = false;
            break;
        }
    }
    if (prime) {
        if (count < 8) {
            H[count] = Math.floor((Math.sqrt(n) % 1) * 2 ** 32);
        }
        K[count++] = Math.floor((Math.cbrt(n) % 1) * 2 ** 32);
    }
}

export function sha256Js(data: Uint8Array): Uint8Array {
    const state = H.slice();
    const w = new Uint32Array(64);
    const full = data.length - (data.length % 64);
    const tail = new Uint8Array(data.length % 64 < 56 ? 64 : 128);
    tail.set(data.subarray(full));
    tail[data.length % 64] = 0x80;
    const bits = new DataView(tail.buffer);
    bits.setUint32(tail.length - 8, Math.floor(data.length / 2 ** 29));
    bits.setUint32(tail.length - 4, (data.length << 3) >>> 0);

    const blocks = (bytes: Uint8Array, end: number) => {
        const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
        for (let at = 0; at < end; at += 64) {
            for (let i = 0; i < 16; i++) {
                w[i] = view.getUint32(at + i * 4);
            }
            for (let i = 16; i < 64; i++) {
                const a = w[i - 15];
                const b = w[i - 2];
                const s0 = ((a >>> 7) | (a << 25)) ^ ((a >>> 18) | (a << 14)) ^ (a >>> 3);
                const s1 = ((b >>> 17) | (b << 15)) ^ ((b >>> 19) | (b << 13)) ^ (b >>> 10);
                w[i] = w[i - 16] + s0 + w[i - 7] + s1;
            }
            let [a, b, c, d, e, f, g, h] = state;
            for (let i = 0; i < 64; i++) {
                const s1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
                const t1 = (h + s1 + ((e & f) ^ (~e & g)) + K[i] + w[i]) | 0;
                const s0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
                const t2 = (s0 + ((a & b) ^ (a & c) ^ (b & c))) | 0;
                h = g;
                g = f;
                f = e;
                e = (d + t1) | 0;
                d = c;
                c = b;
                b = a;
                a = (t1 + t2) | 0;
            }
            state[0] += a;
            state[1] += b;
            state[2] += c;
            state[3] += d;
            state[4] += e;
            state[5] += f;
            state[6] += g;
            state[7] += h;
        }
    };
    blocks(data, full);
    blocks(tail, tail.length);

    const out = new DataView(new ArrayBuffer(32));
    state.forEach((word, i) => out.setUint32(i * 4, word));
    return new Uint8Array(out.buffer);
}

export async function sha256(data: Uint8Array): Promise<Uint8Array> {
    return crypto.subtle ? new Uint8Array(await crypto.subtle.digest("SHA-256", data as Uint8Array<ArrayBuffer>)) : sha256Js(data);
}
