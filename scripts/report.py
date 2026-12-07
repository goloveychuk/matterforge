#!/usr/bin/env python3
"""Summarise bench builds from firmware/bench/out/<spec>/.

  scripts/report.py table <spec>...             bin size / flash / DIRAM per build, delta vs previous row
  scripts/report.py components <specA> <specB>  per-archive flash + static RAM side by side
"""
import json
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "firmware" / "bench" / "out"


def summary(spec):
    kv = {}
    for line in (OUT / spec / "summary.txt").read_text().splitlines():
        for tok in line.split():
            if "=" in tok:
                k, v = tok.split("=", 1)
                kv[k] = v
    return kv


def layout(spec):
    data = json.loads((OUT / spec / "size.json").read_text())
    return {m["name"]: m for m in data["layout"]}


def ram_static(mem):
    # DIRAM .text is IRAM code; .data + .bss is the static data footprint
    parts = mem["parts"]
    return sum(parts.get(s, {}).get("size", 0) for s in (".data", ".bss"))


def table(specs):
    print("| build | .bin bytes | .bin KiB | Δ vs prev (KiB) | Flash code+rodata | IRAM .text | static .data+.bss | build s | ccache hit |")
    print("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
    prev = None
    for spec in specs:
        s, lay = summary(spec), layout(spec)
        b = int(s["bin_bytes"])
        delta = "" if prev is None else f"{(b - prev) / 1024:+.1f}"
        diram = lay["DIRAM"]
        print(f"| `{spec}` | {b:,} | {b / 1024:.1f} | {delta} | {lay['Flash Code']['used']:,} | "
              f"{diram['parts'].get('.text', {}).get('size', 0):,} | {ram_static(diram):,} | "
              f"{s.get('build_seconds', '?')} | {s.get('ccache_hit_rate', '?')} |")
        prev = b


def components(a, b):
    def load(spec):
        rows = {}
        for name, d in json.loads((OUT / spec / "size-components.json").read_text()).items():
            mt = d["memory_types"]
            flash = mt.get("Flash Code", {}).get("size", 0) + mt.get("Flash Data", {}).get("size", 0)
            diram = mt.get("DIRAM", {}).get("sections", {})
            iram = diram.get(".text", {}).get("size", 0)
            ram = sum(diram.get(s, {}).get("size", 0) for s in (".data", ".bss"))
            # .data and IRAM .text are also stored in flash
            rows[name] = (flash + iram + diram.get(".data", {}).get("size", 0), ram)
        return rows

    ra, rb = load(a), load(b)
    names = sorted(set(ra) | set(rb), key=lambda n: -max(ra.get(n, (0, 0))[0], rb.get(n, (0, 0))[0]))
    print(f"| archive | {a} image KiB | {b} image KiB | Δ KiB | {a} RAM KiB | {b} RAM KiB |")
    print("|---|---:|---:|---:|---:|---:|")
    tot = [0, 0, 0, 0]
    for n in names:
        fa, ma = ra.get(n, (0, 0))
        fb, mb = rb.get(n, (0, 0))
        tot = [tot[0] + fa, tot[1] + fb, tot[2] + ma, tot[3] + mb]
        if max(fa, fb) < 4096 and max(ma, mb) < 4096:
            continue
        print(f"| {n} | {fa / 1024:.1f} | {fb / 1024:.1f} | {(fb - fa) / 1024:+.1f} | {ma / 1024:.1f} | {mb / 1024:.1f} |")
    print(f"| **total** | {tot[0] / 1024:.1f} | {tot[1] / 1024:.1f} | {(tot[1] - tot[0]) / 1024:+.1f} | "
          f"{tot[2] / 1024:.1f} | {tot[3] / 1024:.1f} |")


if __name__ == "__main__":
    cmd, args = sys.argv[1], sys.argv[2:]
    {"table": lambda: table(args), "components": lambda: components(*args)}[cmd]()
