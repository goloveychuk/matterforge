export interface Pins {
  sda: number;
  scl: number;
  button: number;
  relay: number;
  fan: number;
}

export const PINS: Pins = { sda: 6, scl: 7, button: 9, relay: 8, fan: 10 };

export const LIMITS = { maxC: 28, minC: 16 } as const satisfies Record<string, number>;
