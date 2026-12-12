/**
 * Matter 1.x commissioning setup payload encoder (Manual 11-digit Verhoeff code + Base38 `MT:...` QR payload)
 * and spec-compliant random `(passcode, discriminator)` generator.
 *
 * Matches `firmware/core/main/mf_commissioning.cpp` byte for byte.
 */

import QRCode from "qrcode";

export const DEFAULT_MATTER_VID = 0xfff1;
export const DEFAULT_MATTER_PID = 0x8000;
export const DEFAULT_MATTER_PASSCODE = 20_202_021;
export const DEFAULT_MATTER_DISCRIMINATOR = 3840; // 0xF00

const B38 = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-.";

const VERHOEFF_D = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 2, 3, 4, 0, 6, 7, 8, 9, 5],
    [2, 3, 4, 0, 1, 7, 8, 9, 5, 6],
    [3, 4, 0, 1, 2, 8, 9, 5, 6, 7],
    [4, 0, 1, 2, 3, 9, 5, 6, 7, 8],
    [5, 9, 8, 7, 6, 0, 4, 3, 2, 1],
    [6, 5, 9, 8, 7, 1, 0, 4, 3, 2],
    [7, 6, 5, 9, 8, 2, 1, 0, 4, 3],
    [8, 7, 6, 5, 9, 3, 2, 1, 0, 4],
    [9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
];

const VERHOEFF_P = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 5, 7, 6, 2, 8, 3, 0, 9, 4],
    [5, 8, 0, 3, 7, 9, 6, 1, 4, 2],
    [8, 9, 1, 6, 0, 4, 3, 5, 2, 7],
    [9, 4, 5, 3, 1, 2, 6, 8, 7, 0],
    [4, 2, 8, 6, 5, 7, 3, 9, 0, 1],
    [2, 7, 9, 3, 8, 0, 6, 4, 1, 5],
    [7, 0, 4, 6, 9, 1, 3, 2, 5, 8],
];

const VERHOEFF_INV = [0, 4, 3, 2, 1, 5, 6, 7, 8, 9];

const FORBIDDEN_PASSCODES = new Set([
    0, 11111111, 22222222, 33333333, 44444444, 55555555, 66666666, 77777777, 88888888, 99999999, 12345678, 87654321,
]);

export function isValidMatterPasscode(p: number): boolean {
    return Number.isInteger(p) && p >= 1 && p <= 99_999_998 && !FORBIDDEN_PASSCODES.has(p);
}

export function generateRandomMatterCredentials(): { passcode: number; discriminator: number } {
    const buf = new Uint32Array(2);
    for (;;) {
        crypto.getRandomValues(buf);
        const passcode = (buf[0] % 99_999_998) + 1;
        const discriminator = buf[1] & 0x0fff;
        if (isValidMatterPasscode(passcode)) {
            return { passcode, discriminator };
        }
    }
}

function verhoeffDigit(digits: string): string {
    let c = 0;
    for (let i = 0; i < digits.length; i++) {
        const d = digits.charCodeAt(digits.length - 1 - i) - 48;
        c = VERHOEFF_D[c][VERHOEFF_P[(i + 1) & 7][d]];
    }
    return String(VERHOEFF_INV[c]);
}

/** 11-digit Matter manual pairing code (without dashes). */
export function encodeManualPairingCode(discriminator: number, passcode: number): string {
    const shortDisc = (discriminator >> 8) & 0xf;
    const c1 = (shortDisc >> 2) & 0x3;
    const c2 = ((shortDisc & 0x3) << 14) | (passcode & 0x3fff);
    const c3 = (passcode >> 14) & 0x1fff;
    const body = `${c1}${String(c2).padStart(5, "0")}${String(c3).padStart(4, "0")}`;
    return body + verhoeffDigit(body);
}

export function formatManualCode(raw11: string): string {
    return `${raw11.slice(0, 4)}-${raw11.slice(4, 7)}-${raw11.slice(7)}`;
}

/** Matter Base38 QR payload (`MT:...`, 22 chars; discoveryCaps 0x02 = BLE). */
export function encodeMatterQrPayload(vid: number, pid: number, discriminator: number, passcode: number, discoveryCaps = 0x02): string {
    const raw = new Uint8Array(11);
    const putBits = (bitPos: number, val: number, width: number) => {
        for (let i = 0; i < width; i++) {
            if ((val >>> i) & 1) {
                const p = bitPos + i;
                raw[p >> 3] |= 1 << (p & 7);
            }
        }
    };
    putBits(0, 0, 3); // version
    putBits(3, vid & 0xffff, 16);
    putBits(19, pid & 0xffff, 16);
    putBits(35, 0, 2); // standard commissioning flow
    putBits(37, discoveryCaps & 0xff, 8);
    putBits(45, discriminator & 0x0fff, 12);
    putBits(57, passcode & 0x07ffffff, 27);

    let out = "MT:";
    for (let i = 0; i < 11; i += 3) {
        const nbytes = Math.min(3, 11 - i);
        let v = 0;
        for (let b = 0; b < nbytes; b++) {
            v |= raw[i + b] << (8 * b);
        }
        const chars = nbytes === 3 ? 5 : nbytes === 2 ? 4 : 2;
        for (let c = 0; c < chars; c++) {
            out += B38[v % 38];
            v = Math.floor(v / 38);
        }
    }
    return out;
}

/** Renders a scannable SVG QR code (white quiet zone, black modules). */
export function renderQrSvg(payload: string): Promise<string> {
    return QRCode.toString(payload, {
        type: "svg",
        errorCorrectionLevel: "M",
        margin: 2,
        width: 176,
        color: { dark: "#000000", light: "#ffffff" },
    });
}
