/*
 * Model of everything around mf_mains.c: the mains, a zero-cross detector with its faults, the MCPWM timer with shadow
 * registers that latch at count 0, and interrupts that are late or masked. It records each gate pulse against the TRUE
 * zero crossings, which is what a lamp sees.
 */
#pragma once

#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "mf_mains.h"

typedef struct {
    double from, to; /* seconds */
} span_t;

typedef struct {
    uint32_t tick_hz, quantum;
    double seconds;
    /* mains */
    double hz;                /* default 50 */
    double hz_per_s;          /* ramp, between ramp.from and ramp.to */
    span_t ramp;
    double step_at, step_hz, step_phase; /* a jump of frequency and phase (half cycles) */
    double phase;             /* 0..1 of a half cycle */
    double ppm;               /* crystal error */
    int64_t t0;               /* capture timer at time 0 */
    /* detector */
    bool square, second_only, active_low;
    double width_us;          /* pulse */
    double noise_us;          /* RMS, per crossing */
    double edge_noise_us;     /* RMS, per edge */
    double asym_us;           /* +- on alternate crossings; for square: rising early, falling late */
    double drift_us_s;        /* of the pulse width, or of asym_us for square */
    int chatter;              /* extra edge pairs within 50 us of each edge */
    double p_miss;            /* probability that a crossing gives no pulse */
    double p_ragged;          /* probability that a pulse ends 700 us early */
    double spurious_hz;       /* 5 us spikes at random times, or dips where the signal is high */
    double shift_at, shift_us; /* from then on every second crossing is off by this */
    double stray_at;          /* a single pulse, also while there is no signal */
    double odd_us;            /* once a second one mains cycle of the detector is off by this */
    int fire_burst;           /* spikes right after each gate-on, or dips where the signal is high */
    double burst_us;          /* and their width; default 5 */
    double gate2_us;          /* a second lamp opens its gate this much later, with the same spikes */
    span_t loss, garbage;     /* no signal at all; only random edges */
    /* CPU */
    double latency_us;        /* interrupts are up to this late; default 30 */
    span_t masked[4];
    double mask_every_s, mask_for_s; /* periodic flash writes */
    /* dimmer */
    mf_phasecut_cfg_t pc;
    uint32_t brightness;
    double set_at[4];         /* later brightness changes; 0 = unused */
    uint32_t set_to[4];
    bool raw_time;            /* keep the records from the start */
} sim_cfg_t;

typedef struct {
    double t;     /* true time of the zero, seconds */
    float delay;  /* gate-on after the zero, us; negative when the gate stayed off */
    float power;  /* 0..1 of a resistive load */
} half_t;

#define SIM_MAX_HALVES 40000

typedef struct {
    half_t h[SIM_MAX_HALVES];
    int n;
    double first_on;      /* seconds, -1 = never */
    int overlaps;         /* gate pulses that touch a true zero */
    int bad_len;          /* cycle lengths the hardware cannot do */
    double on_time;       /* gated half cycles in seconds */
    mf_mains_stats_t stats;
} sim_out_t;

static uint32_t s_rng = 1;

static uint32_t rnd32(void)
{
    s_rng ^= s_rng << 13;
    s_rng ^= s_rng >> 17;
    s_rng ^= s_rng << 5;
    return s_rng;
}

static double rnd(void)
{
    return rnd32() / 4294967296.0;
}

static double gauss(void)
{
    double u = rnd() + 1e-12;
    return sqrt(-2 * log(u)) * cos(2 * M_PI * rnd());
}

static bool within(span_t s, double t)
{
    return s.to > s.from && t >= s.from && t < s.to;
}

static double power_of(double u)
{
    return u - sin(2 * M_PI * u) / (2 * M_PI);
}

typedef struct {
    int64_t t;
    bool rising;
} edge_t;

#define SIM_Q 512

typedef struct {
    edge_t q[SIM_Q]; /* sorted by time */
    int n;
} edges_t;

static void add_edge(edges_t *e, int64_t t, bool rising)
{
    if (e->n == SIM_Q) abort();
    int i = e->n++;
    for (; i > 0 && e->q[i - 1].t > t; i--) e->q[i] = e->q[i - 1];
    e->q[i] = (edge_t){t, rising};
}

static double mains_hz(const sim_cfg_t *c, double t)
{
    double hz = c->hz ? c->hz : 50;
    if (c->ramp.to > c->ramp.from && t > c->ramp.from) hz += c->hz_per_s * (fmin(t, c->ramp.to) - c->ramp.from);
    if (c->step_at && t >= c->step_at) hz += c->step_hz;
    return hz;
}

static double masked_until(const sim_cfg_t *c, double t)
{
    for (int i = 0; i < 4; i++) {
        if (within(c->masked[i], t)) return c->masked[i].to;
    }
    if (c->mask_every_s) {
        double k = floor(t / c->mask_every_s) * c->mask_every_s;
        if (k > 0 && t < k + c->mask_for_s) return k + c->mask_for_s;
    }
    return t;
}

static bool level_at(const edges_t *q, int64_t t)
{
    int i = 0;
    while (i < q->n && q->q[i].t <= t) i++;
    return i ? q->q[i - 1].rising : q->n && !q->q[0].rising;
}

/* Noise holds the input at the other level from t to t + w. An edge of the signal in between is hidden, and shows in the
 * level afterwards. */
static void add_spike(edges_t *q, int64_t t, int64_t w)
{
    bool before = level_at(q, t), after = level_at(q, t + w);
    int n = 0;
    for (int i = 0; i < q->n; i++) {
        if (q->q[i].t <= t || q->q[i].t > t + w) q->q[n++] = q->q[i];
    }
    q->n = n;
    add_edge(q, t, !before);
    if (after == before) add_edge(q, t + w, after);
}

static void sim_run(const sim_cfg_t *c, sim_out_t *o)
{
    memset(o, 0, sizeof(*o));
    o->first_on = -1;
    const double rate = c->tick_hz * (1 + c->ppm * 1e-6), us = rate / 1e6;
    const uint32_t q = c->quantum, tpu = c->tick_hz / 1000000;
#define TICKS(sec) (c->t0 + (int64_t)llround((sec) * rate))

    static mf_mains_t m;
    static mf_phasecut_t pc;
    mf_mains_init(&m, c->tick_hz, q, 0);
    mf_phasecut_init(&pc, &c->pc, c->tick_hz);
    mf_phasecut_set(&pc, c->brightness);

    static edges_t eq;
    eq.n = 0;
    double zero[8]; /* the latest true zeros, seconds; zero[7] is the newest */
    double half0 = 0.5 / mains_hz(c, 0);
    for (int i = 0; i < 8; i++) zero[i] = (c->phase + i - 7) * half0;
    uint32_t zn = 7;
    bool jumped = false;
    if (c->stray_at) {
        add_edge(&eq, TICKS(c->stray_at), true);
        add_edge(&eq, TICKS(c->stray_at + 1e-3), false);
    }
    double next_spur = c->spurious_hz ? -log(rnd() + 1e-12) / c->spurious_hz : 1e9;

    /* timer */
    int64_t start = TICKS(0), len = c->tick_hz / 100, shadow_len = len;
    mf_gate_t gate = {0}, shadow_gate = {0};
    /* interrupt state */
    bool pend_edge[2] = {0}, pend_zero = false;
    int64_t latch[2] = {0}, isr_at = INT64_MAX;
    int edges_in_cycle = 0, set_i = 0;
    double latency = c->latency_us ? c->latency_us : 30;

    for (;;) {
        double now_s = (double)(start - c->t0) / rate;
        if (now_s > c->seconds) break;

        /* keep the detector two half cycles ahead of the timer */
        while (zero[7] < now_s + 0.05) {
            memmove(zero, zero + 1, 7 * sizeof(zero[0]));
            zero[7] += 0.5 / mains_hz(c, zero[7]);
            zn++;
            if (c->step_at && !jumped && zero[7] >= c->step_at) {
                zero[7] += c->step_phase * half0;
                jumped = true;
            }
            double z = zero[7], sign = zn & 1 ? 1 : -1;
            if (within(c->loss, z) || within(c->garbage, z)) continue;
            if (c->p_miss && rnd() < c->p_miss) continue;
            double e[2], n = c->noise_us * gauss();
            if (c->odd_us && (zn & 127) < 2 + (zn >> 7 & 1) && (zn & 127) >= (zn >> 7 & 1)) n += c->odd_us;
            if (c->shift_at && z > c->shift_at && (zn & 1)) n += c->shift_us;
            bool pol[2];
            int count = 2;
            if (c->square) {
                count = 1;
                pol[0] = zn & 1;
                e[0] = n + (c->asym_us + c->drift_us_s * z) * sign;
            } else {
                if (c->second_only && (zn & 1)) continue;
                double w = c->width_us + c->drift_us_s * z;
                e[0] = n + c->asym_us * sign - w / 2;
                e[1] = n + c->asym_us * sign + w / 2 - (c->p_ragged && rnd() < c->p_ragged ? 700 : 0);
                pol[0] = !c->active_low;
                pol[1] = c->active_low;
            }
            for (int i = 0; i < count; i++) {
                double at = z + (e[i] + c->edge_noise_us * gauss()) * 1e-6;
                add_edge(&eq, TICKS(at), pol[i]);
                for (int k = 0; k < c->chatter; k++) {
                    double b = at + rnd() * 40e-6;
                    add_edge(&eq, TICKS(b), !pol[i]);
                    add_edge(&eq, TICKS(b + 3e-6), pol[i]);
                }
            }
        }
        while (next_spur < now_s + 0.05) {
            if (!within(c->loss, next_spur)) {
                add_spike(&eq, TICKS(next_spur), (int64_t)(5 * us));
            }
            next_spur += -log(rnd() + 1e-12) / c->spurious_hz;
        }
        if (within(c->garbage, now_s)) {
            for (int k = (int)(rnd() * 4); k > 0; k--) add_edge(&eq, start + (int64_t)(rnd() * (double)len), rnd32() & 1);
        }

        /* the running timer cycle: hardware events in order, interrupts in between */
        int64_t end = start + len;
        for (;;) {
            int64_t te = eq.n ? eq.q[0].t : INT64_MAX;
            int64_t hw = te < end ? te : end;
            if (isr_at <= hw) {
                int64_t now = isr_at;
                isr_at = INT64_MAX;
                int first = rnd32() & 1;
                for (int i = 0; i < 2; i++) {
                    int p = first ^ i;
                    if (!pend_edge[p]) continue;
                    pend_edge[p] = false;
                    if (++edges_in_cycle <= MF_EDGES_PER_CYCLE_MAX) mf_mains_edge(&m, (uint32_t)latch[p], p);
                }
                if (pend_zero) {
                    pend_zero = false;
                    edges_in_cycle = 0;
                    if (now + 300 * tpu < end) { /* as the driver: never write close to the latch */
                        uint32_t measured = (uint32_t)(start + (now - start) % q);
                        mf_mains_cycle_t r = mf_mains_cycle(&m, measured, (uint32_t)len);
                        shadow_gate = mf_phasecut_step(&pc, r.next_len, r.fire_ok);
                        mf_mains_gate(&m, 0, shadow_gate.on, shadow_gate.fire);
                        if (c->gate2_us) mf_mains_gate(&m, 1, shadow_gate.on, shadow_gate.fire + (uint32_t)(c->gate2_us * tpu));
                        if (r.next_len % q || r.next_len / q > 65535 || r.next_len < 2000 * tpu) o->bad_len++;
                        shadow_len = r.next_len;
                        double s = (double)(now - c->t0) / rate;
                        while (set_i < 4 && c->set_at[set_i] && s >= c->set_at[set_i]) mf_phasecut_set(&pc, c->set_to[set_i++]);
                    }
                }
                continue;
            }
            bool is_edge = te < end;
            if (is_edge) {
                latch[eq.q[0].rising] = te; /* overwrites an edge nobody has read */
                pend_edge[eq.q[0].rising] = true;
                memmove(eq.q, eq.q + 1, (size_t)--eq.n * sizeof(eq.q[0]));
            } else {
                pend_zero = true;
            }
            if (isr_at == INT64_MAX) {
                double s = (double)(hw - c->t0) / rate + (2 + rnd() * latency) * 1e-6;
                isr_at = TICKS(masked_until(c, s));
            }
            if (!is_edge) break;
        }

        /* the pulse of the cycle that starts now */
        start = end;
        len = shadow_len;
        gate = shadow_gate;
        int64_t on = start + gate.fire / q * q, off = start + gate.end / q * q;
        double at = (double)(start - c->t0) / rate;
        int zi = 7;
        while (zi > 1 && zero[zi] > at + half0 / 2) zi--;
        double z = zero[zi], next = zero[zi < 7 ? zi + 1 : 7], on_s = (double)(on - c->t0) / rate;
        half_t h = {.t = z, .delay = -1, .power = 0};
        if (gate.on) {
            if (on_s <= z || (double)(off - c->t0) / rate >= next) o->overlaps++;
            h.delay = (float)((on_s - z) * 1e6);
            h.power = (float)power_of(fmin(1, fmax(0, (next - on_s) / (next - z))));
            if (o->first_on < 0) o->first_on = z;
            o->on_time += next - z;
            for (int k = 0; k < c->fire_burst * (c->gate2_us ? 2 : 1); k++) {
                double w = c->burst_us ? c->burst_us : 5;
                int64_t t = on + (int64_t)((2 + (w + 7) * (k % c->fire_burst) + (k < c->fire_burst ? 0 : c->gate2_us)) * us);
                add_spike(&eq, t, (int64_t)(w * us));
            }
        }
        if (o->n < SIM_MAX_HALVES) o->h[o->n++] = h;
    }
    o->stats = m.stats;
#undef TICKS
}

/* ---- what a lamp sees between `from` and `to` ---- */

typedef struct {
    int n, dark;          /* half cycles, and how many of them had no pulse */
    double step_rms, step_max; /* us: change of the firing delay from one half cycle to the next */
    double delay_rms, delay_max; /* us: deviation of the firing delay from its mean */
    double vis_rms, vis_max;     /* %: power in the 0.5..30 Hz band, relative to its mean */
    double power;
} seen_t;

static seen_t seen(const sim_out_t *o, double from, double to)
{
    seen_t s = {0};
    double mean = 0, power = 0;
    int on = 0;
    for (int i = 0; i < o->n; i++) {
        const half_t *h = &o->h[i];
        if (h->t < from || h->t >= to) continue;
        s.n++;
        if (h->delay < 0) {
            s.dark++;
            continue;
        }
        on++;
        mean += h->delay;
        power += h->power;
    }
    if (!on) return s;
    mean /= on;
    power /= on;
    double last = -1, lp = 0, slow = 0;
    int k = 0;
    const double dt = 0.01, a30 = 1 - exp(-2 * M_PI * 30 * dt), a05 = 1 - exp(-2 * M_PI * 0.5 * dt);
    for (int i = 0; i < o->n; i++) {
        const half_t *h = &o->h[i];
        if (h->t < from || h->t >= to) continue;
        double rel = h->power / power - 1;
        lp += a30 * (rel - lp);
        slow += a05 * (lp - slow);
        double v = fabs(lp - slow) * 100;
        if (h->delay >= 0) {
            double d = h->delay - mean;
            s.delay_rms += d * d;
            s.delay_max = fmax(s.delay_max, fabs(d));
            if (last >= 0) {
                s.step_rms += (h->delay - last) * (h->delay - last);
                s.step_max = fmax(s.step_max, fabs(h->delay - last));
                k++;
            }
        }
        last = h->delay;
        s.vis_rms += v * v;
        s.vis_max = fmax(s.vis_max, v);
    }
    s.step_rms = sqrt(s.step_rms / (k ? k : 1));
    s.delay_rms = sqrt(s.delay_rms / on);
    s.vis_rms = sqrt(s.vis_rms / s.n);
    s.power = power;
    return s;
}
