export const clamp = (v: number, lo: number, hi: number): number => Math.max(lo, Math.min(hi, v));

export class Hysteresis {
  private state = false;
  constructor(private readonly high: number, private readonly low: number) {}
  update(value: number): boolean {
    if (!this.state && value >= this.high) this.state = true;
    else if (this.state && value <= this.low) this.state = false;
    return this.state;
  }
}
