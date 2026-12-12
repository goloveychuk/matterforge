// Embedded `@matterforge/drivers/bme280/device`: Bosch BME280 temperature/humidity driver.
// Bundled into logic.lbc (strict ES5 → mquickjs bytecode); runs on the ESP32.

interface I2cBus {
  write(addr: number, bytes: number[]): void;
  writeRead(addr: number, tx: number[], rxLen: number): Uint8Array;
}
interface SensorEndpoint {
  setTemperature?(celsius: number): void;
  setHumidity?(percent: number): void;
}
interface Config {
  bus: I2cBus;
  addr: number;
  temperature: SensorEndpoint;
  humidity: SensorEndpoint;
}

const u16 = (b: Uint8Array, i: number) => b[i] | (b[i + 1] << 8);
const s16 = (b: Uint8Array, i: number) => (u16(b, i) << 16) >> 16;
const s12 = (v: number) => (v << 20) >> 20;

function readCalibration(bus: I2cBus, addr: number) {
  const t = bus.writeRead(addr, [0x88], 26);
  const h = bus.writeRead(addr, [0xe1], 7);
  return {
    T1: u16(t, 0), T2: s16(t, 2), T3: s16(t, 4),
    H1: t[25], H2: s16(h, 0), H3: h[2],
    H4: s12((h[3] << 4) | (h[4] & 0x0f)), H5: s12((h[5] << 4) | (h[4] >> 4)), H6: (h[6] << 24) >> 24,
  };
}

export default function bme280({ bus, addr, temperature, humidity }: Config) {
  const cal = readCalibration(bus, addr);
  bus.write(addr, [0xf2, 0x01]); // ctrl_hum: humidity oversampling x1
  bus.write(addr, [0xf4, 0x27]); // ctrl_meas: T/P x1, normal mode
  return {
    poll() {
      const d = bus.writeRead(addr, [0xf7], 8);
      const adcT = (d[3] << 12) | (d[4] << 4) | (d[5] >> 4);
      const adcH = (d[6] << 8) | d[7];
      const v1 = (adcT / 16384 - cal.T1 / 1024) * cal.T2;
      const v2 = (adcT / 131072 - cal.T1 / 8192) ** 2 * cal.T3;
      const tFine = v1 + v2;
      let h = tFine - 76800;
      h = (adcH - (cal.H4 * 64 + (cal.H5 / 16384) * h)) *
        ((cal.H2 / 65536) * (1 + (cal.H6 / 67108864) * h * (1 + (cal.H3 / 67108864) * h)));
      h = Math.min(100, Math.max(0, h * (1 - (cal.H1 * h) / 524288)));
      temperature.setTemperature?.(tFine / 5120);
      humidity.setHumidity?.(h);
    },
  };
}
