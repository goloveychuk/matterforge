/* Mains tracking and phase-cut scheduling of the AC dimmer. See mf_mains.h for how the pieces fit. */
#include "mf_mains.h"

#include <math.h>
#include <string.h>

/* ---- phase cut ---- */

#define Q24_ONE (1u << 24)

uint32_t mf_phasecut_conduction(uint32_t power_q16)
{
    if (power_q16 == 0) return 0;
    if (power_q16 >= 65535) return 65535;
    const float two_pi = 6.2831853f;
    float p = (float)power_q16 / 65535.0f;
    uint32_t lo = 0, hi = 65535; /* power(lo) < p <= power(hi) */
    while (hi - lo > 1) {
        uint32_t mid = (lo + hi) / 2;
        float u = (float)mid / 65535.0f;
        if (u - sinf(two_pi * u) / two_pi < p) lo = mid;
        else hi = mid;
    }
    return hi;
}

void mf_phasecut_init(mf_phasecut_t *p, const mf_phasecut_cfg_t *cfg, uint32_t tick_hz)
{
    memset(p, 0, sizeof(*p));
    p->tick_hz = tick_hz;
    p->max_power = cfg->max_power < 65535 ? cfg->max_power : 65535;
    p->min_power = cfg->min_power < p->max_power ? cfg->min_power : p->max_power;
    p->bottom = mf_phasecut_conduction(p->min_power) << 8;
    if (!p->bottom) p->bottom = 1; /* 0 means off */
    p->boost = mf_phasecut_conduction(cfg->boost_power) << 8;
    uint32_t per_ms = tick_hz / 1000, max_ms = UINT32_MAX / per_ms;
    p->ramp_ticks = (cfg->ramp_ms < max_ms ? cfg->ramp_ms : max_ms) * per_ms;
    p->boost_ticks = (cfg->boost_ms < max_ms ? cfg->boost_ms : max_ms) * per_ms;
}

void mf_phasecut_set(mf_phasecut_t *p, uint32_t brightness_q16)
{
    uint32_t target = 0;
    if (brightness_q16) {
        uint32_t b = (brightness_q16 < 65535 ? brightness_q16 : 65535) - 1;
        uint32_t power = p->min_power + (uint32_t)((uint64_t)(p->max_power - p->min_power) * b / 65534);
        target = mf_phasecut_conduction(power);
        if (!target) target = 1;
    }
    p->target = target;
}

mf_gate_t mf_phasecut_step(mf_phasecut_t *p, uint32_t half, bool fire_ok)
{
    mf_gate_t off = {0};
    uint32_t us = p->tick_hz / 1000000, target = p->target << 8;
    if (!fire_ok || (!p->cur && !target)) {
        p->cur = p->boost_left = 0;
        return off;
    }
    if (target && target < p->bottom) target = p->bottom;

    if (!p->cur) { /* turning on */
        p->cur = p->bottom;
        p->boost_left = p->boost_ticks;
        if (p->boost_left && p->cur < p->boost) p->cur = p->boost;
    } else {
        uint32_t goal = target ? target : p->bottom;
        if (!target) p->boost_left = 0;
        if (p->boost_left) {
            p->boost_left = p->boost_left > half ? p->boost_left - half : 0;
            if (goal < p->boost) goal = p->boost;
        }
        if (p->cur != goal) {
            uint32_t step = p->ramp_ticks > half ? (uint32_t)(((uint64_t)half << 24) / p->ramp_ticks) : Q24_ONE;
            if (p->cur < goal) p->cur = goal - p->cur > step ? p->cur + step : goal;
            else p->cur = p->cur - goal > step ? p->cur - step : goal;
        } else if (!target) {
            p->cur = 0;
            return off;
        }
    }

    uint32_t guard = MF_GATE_END_GUARD_US * us, fire_min = MF_GATE_FIRE_MIN_US * us, pulse = MF_GATE_MIN_PULSE_US * us;
    if (half < guard + pulse + fire_min) return off;
    mf_gate_t g = {.on = true, .end = half - guard};
    g.fire = half - (uint32_t)(((uint64_t)half * p->cur) >> 24);
    if (g.fire < fire_min) g.fire = fire_min;
    if (g.fire > g.end - pulse) g.fire = g.end - pulse;
    return g;
}

/* ---- mains tracker: shared helpers ---- */

#define HZ_MIN 44
#define HZ_MAX 66

#define ACQ_PAIRS     6   /* mains cycles that have to agree before locking */
#define GLITCH_US     60  /* searching: shorter levels are chatter on a slow slope */
#define PERIOD_TOL_US 300 /* searching: spread of the measured periods */
#define SQUARE_MIN_DUTY 25 /* %: a weak half-wave optocoupler conducts for much less than half of the time */
#define ASYM_MAX_US   800 /* searching: the two pulses of a mains cycle are half a cycle apart within this */

#define N_START 6  /* loop memory right after locking, in mains cycles */
#define N_FAST  12 /* after the mains turned out to move faster than the loop */
#define N_SLOW  60 /* settled: natural frequency about 0.3 Hz, a noise filter that still follows 2 mHz/s within 10 us */

#define ALIGN_US       50  /* a timer cycle that starts this close to the zero may fire */
#define MISALIGN_US    400 /* and keeps firing up to here, half of MF_GATE_END_GUARD_US */
#define FAR_US         250 /* measured errors beyond this stop the gates: the mains are moving away */
#define GATE_NOISE_US  200 /* edges this soon after a gate-on are doubtful. Less than FAR_US: see track_edge() */
#define SLEW_US        3   /* largest correction of one timer cycle while the lamp is on */
#define LOST_HALVES    50
#define GAP_MAX_S      3   /* without a single call for this long: start over */
#define RUN_MIN        3   /* cycles after a gap before missing edges count as missing */

static inline uint32_t int_part(uint64_t q16)
{
    return (uint32_t)(q16 >> 16);
}

static inline int32_t iabs(int32_t v)
{
    return v < 0 ? -v : v;
}

/* Rounds to nearest; b > 0 */
static int32_t div_round(int32_t a, int32_t b)
{
    a += b / 2;
    return a / b - (a % b < 0);
}

void mf_mains_init(mf_mains_t *m, uint32_t tick_hz, uint32_t quantum, int32_t offset_us)
{
    memset(m, 0, sizeof(*m));
    m->tick_hz = tick_hz;
    m->quantum = quantum;
    m->us = tick_hz / 1000000;
    m->offset = offset_us * (int32_t)m->us;
}

/* ---- searching ----
 *
 * Collects the latest edges until ACQ_PAIRS mains cycles of them repeat with one period. That also tells the shape of
 * the signal, and gives a first phase and frequency that are already good to a few microseconds. */

#define EDGE_T(i)      (m->acq[i] & ~1u)
#define EDGE_RISING(i) (m->acq[i] & 1u)

/* Edges closer than GLITCH_US are one level change, at the time of the first and to the level of the last of them. That
 * also makes the order within them irrelevant, and drops short pulses, which end at the level they started from. */
static void acq_add(mf_mains_t *m, uint32_t t, bool rising)
{
    uint32_t v = (t & ~1u) | rising, n = m->acq_n;
    if (n && iabs((int32_t)(t - m->acq_last)) < GLITCH_US * (int32_t)m->us) {
        uint32_t first = (int32_t)(t - EDGE_T(n - 1)) < 0 ? t & ~1u : EDGE_T(n - 1), level = EDGE_RISING(n - 1);
        if ((int32_t)(t - m->acq_last) >= 0) {
            m->acq_last = t;
            level = rising;
        }
        m->acq[n - 1] = first | level;
        return;
    }
    /* A late interrupt can deliver the end of a pulse before its start: put the start where it belongs. Only a little
     * earlier: after half a counter turn without edges every new one would look earlier than the last. */
    bool earlier = n && EDGE_T(n - 1) - t < m->tick_hz / 50;
    if (earlier) {
        bool fits = EDGE_RISING(n - 1) != rising &&
                    (n < 2 || (EDGE_RISING(n - 2) != rising && (int32_t)(t - EDGE_T(n - 2)) > 0));
        if (!fits) return;
    } else {
        if (n > 1 && EDGE_RISING(n - 1) == EDGE_RISING(n - 2)) n--;
        m->acq_last = t;
    }
    if (n == MF_ACQ_EDGES) memmove(m->acq, m->acq + 1, --n * sizeof(m->acq[0]));
    m->acq[n] = v;
    if (earlier) {
        m->acq[n] = m->acq[n - 1];
        m->acq[n - 1] = v;
    }
    m->acq_n = (uint8_t)(n + 1);
}

static bool in_range(uint32_t v, uint32_t lo, uint32_t hi)
{
    return v >= lo && v <= hi;
}

/* Locks when the buffered edges are good. The timer does not matter yet: mf_mains_cycle() aligns it afterwards. */
static bool try_lock(mf_mains_t *m)
{
    uint32_t n = m->acq_n, tol = PERIOD_TOL_US * m->us;
    if (n > 1 && EDGE_RISING(n - 1) == EDGE_RISING(n - 2)) n--;
    if (n < 2 * ACQ_PAIRS + 1) return false;
    uint32_t full_min = m->tick_hz / HZ_MAX, full_max = m->tick_hz / HZ_MIN;
    uint32_t gap1 = EDGE_T(n - 1) - EDGE_T(n - 2), gap2 = EDGE_T(n - 2) - EDGE_T(n - 3), sum = gap1 + gap2;
    uint32_t pulse = gap1 < gap2 ? gap1 : gap2;

    uint32_t per; /* edges per mains cycle */
    if (in_range(sum, full_min / 2 - tol, full_max / 2 + tol)) per = 4;
    else if (in_range(sum, full_min, full_max)) per = 2;
    else return false;
    bool square = per == 2 && pulse > sum / 100 * SQUARE_MIN_DUTY;
    if (per == 4 && pulse > sum / 100 * 47) return false; /* no telling which level is the pulse */

    /* Pairs start with the leading edge of a pulse, or the rising edge of a square signal */
    bool last_is_second = square ? !EDGE_RISING(n - 1) : gap1 < gap2;
    uint32_t end = last_is_second ? n : n - 1, need = per * ACQ_PAIRS;
    if (end < need) return false;
    uint32_t first = end - need, base = EDGE_T(first);
    bool lead_rising = EDGE_RISING(first);

    uint32_t dmin = UINT32_MAX, dmax = 0;
    for (uint32_t i = first; i < end; i++) {
        if (i > first && EDGE_RISING(i) == EDGE_RISING(i - 1)) return false;
        if (i + per >= end) continue;
        uint32_t d = EDGE_T(i + per) - EDGE_T(i);
        if (d < dmin) dmin = d;
        if (d > dmax) dmax = d;
    }
    if (dmin < full_min || dmax > full_max || dmax - dmin > tol) return false;

    /* Least squares over the pairs: pos[j] is four times the centre of mains cycle j */
    int64_t total = 0, slope = 0, width = 0, apart_sum = 0;
    for (uint32_t j = 0; j < ACQ_PAIRS; j++) {
        uint32_t e[4];
        for (uint32_t i = 0; i < 4; i++) e[i] = EDGE_T(first + per * j + i % per) - base;
        int64_t pos = (int64_t)e[0] + e[1] + e[2] + e[3];
        total += pos;
        slope += ((int64_t)(2 * j) - (ACQ_PAIRS - 1)) * pos;
        width += (int64_t)(e[1] - e[0]) + (e[3] - e[2]);
        if (per == 4) { /* two pulses per mains cycle, but are they half a cycle apart and alike? */
            uint32_t w0 = e[1] - e[0], w1 = e[3] - e[2], apart = (e[2] + e[3]) / 2 - (e[0] + e[1]) / 2;
            if (!in_range(w1, w0 - w0 / 4 - w0 / 8, w0 + w0 / 2 + 50 * m->us)) return false;
            if (!in_range(apart, dmin / 2 - ASYM_MAX_US * m->us, dmax / 2 + ASYM_MAX_US * m->us)) return false;
            apart_sum += apart;
        }
    }
    int64_t full = slope * 65536 / (4 * 35); /* 35 = 2 * sum((j - 2.5)^2) for 6 pairs */
    _Static_assert(ACQ_PAIRS == 6, "the divisor above and the mean below");
    int64_t last = total * 65536 / (4 * ACQ_PAIRS) + full * (ACQ_PAIRS - 1) / 2;
    m->half = full / 2;
    if (square || per == 4) last -= m->half / 2; /* the centre of the cycle lies between its two crossings */

    m->z = ((uint64_t)(base + (uint32_t)m->offset) << 16) + (uint64_t)last;
    m->width_q6 = (int32_t)(width * 64 / (2 * ACQ_PAIRS)) - (square ? (int32_t)(m->half >> 10) : 0);
    m->every_zero = per == 4;
    m->lead_rising = lead_rising;
    m->k = 8; /* even: the first crossing of a pair */
    m->pair = 8; /* part of the first pair may have passed already */
    m->pend = 0;
    m->err_avg = 0;
    m->noise_q8 = 0;
    m->n = N_START;
    m->idle = 0;
    m->far_off = false;
    m->suspect = m->unusable = 0;
    m->asym_known = per == 4;
    m->asym = per == 4 ? (int32_t)(apart_sum / ACQ_PAIRS) - (int32_t)int_part((uint64_t)m->half) : 0;
    m->foreign = 0;
    m->foreign_open = false;
    m->foreign_t = base;
    m->aligned = false;
    memset(m->slot, 0, sizeof(m->slot));
    m->tracking = true;
    m->stats.shape = square ? MF_ZC_SQUARE : MF_ZC_PULSE;
    return true;
}

static void lose_lock(mf_mains_t *m)
{
    m->tracking = false;
    m->aligned = false;
    m->acq_n = 0;
    m->stats.locked = false;
    m->stats.lock_losses++;
}

/* ---- tracking ----
 *
 * Crossings are numbered; every edge is matched to the one it must belong to, or rejected. Once per mains cycle the two
 * crossings of a pair are averaged, because most detectors see positive and negative half cycles differently, and the
 * average corrects phase and period (a second-order loop). Its gains are those of a least-squares fit over the last n
 * mains cycles: n starts small, grows to N_SLOW, and drops when the error shows that the mains moved. */

static int32_t edge_window(const mf_mains_t *m)
{
    return (int32_t)int_part((uint64_t)m->half) / 10;
}

static bool right_width(const mf_mains_t *m, int32_t width)
{
    return iabs(width - m->width_q6 / 64) <= iabs(m->width_q6) / 256 + 150 * (int32_t)m->us;
}

static void track_edge(mf_mains_t *m, uint32_t t, bool rising)
{
    bool square = m->stats.shape == MF_ZC_SQUARE;
    uint32_t which = square ? !rising : rising != m->lead_rising;
    int32_t half = (int32_t)int_part((uint64_t)m->half);
    int32_t rel = (int32_t)(t + (uint32_t)m->offset - int_part(m->z)); /* as if the edge were the zero itself */
    rel += which ? -m->width_q6 / 128 : m->width_q6 / 128;
    if (iabs(rel) > GAP_MAX_S * (int32_t)m->tick_hz) return;

    int32_t away = div_round(rel, half);
    uint32_t idx = m->k + (uint32_t)away;
    /* The loop keeps the average of a pair at zero, so its crossings are half the asymmetry before and after it */
    int32_t err = rel - away * half + (idx & 1 ? -m->asym / 2 : m->asym / 2);
    bool expected = square ? (idx & 1) == which : m->every_zero || !(idx & 1);
    if (!expected || iabs(err) > FAR_US * (int32_t)m->us) {
        /* Noise makes short pulses; one of the right width in the wrong place is the detector itself. That includes places
         * inside the window: a source that takes over can put one edge of every pulse inside and the other outside. */
        int32_t width = (int32_t)(t - m->foreign_t) - (square ? half + m->asym : 0);
        if (which && m->foreign_open && right_width(m, width) && (square || width >= m->width_q6 / 128) &&
            m->foreign < UINT8_MAX) {
            m->foreign++;
        }
        bool in_order = (int32_t)(t - m->foreign_t) > 0; /* else its end has been here already */
        m->foreign_open = !which && in_order;
        if (in_order) m->foreign_t = t;
    } else {
        m->foreign_open = false;
    }
    if (!expected || iabs(err) > edge_window(m)) {
        m->stats.rejected++;
        return;
    }
    mf_zc_slot_t *s = &m->slot[idx % 4];
    if (s->idx != idx) *s = (mf_zc_slot_t){.idx = idx};
    /* A gate that opens can disturb a square signal. Its spike is always where the tracker expects it, because the tracker
     * times the gate: taking it for the edge would mean to follow itself. The spike comes right after the gate-on, so of
     * edges close to one the one that is furthest from it counts. While the true edge is lost in between, the error stays
     * below what `far_off` allows. Pulses need no such rule: noise at one of their edges does not have their width. */
    uint32_t reach = GATE_NOISE_US * m->us, clear = reach;
    for (int i = 0; square && i < 2 * MF_MAINS_GATES; i++) {
        uint32_t since = t - m->opens[i / 2][i % 2];
        if (since < clear) clear = since;
    }
    uint8_t bit = (uint8_t)(1u << which);
    if (s->have & bit) {
        /* Close to two different gates, the distances say nothing */
        bool two_gates = clear < reach && s->clear[which] < reach && (uint32_t)iabs((int32_t)(t - s->t[which])) > reach;
        bool same = two_gates || clear == s->clear[which];
        if (same ? iabs(s->err[which]) <= iabs(err) : clear < s->clear[which]) return; /* chatter: the nearest edge counts */
    }
    s->have |= bit;
    s->clear[which] = clear;
    s->t[which] = t;
    s->err[which] = err;
}

/* Phase error of crossing idx <= k against the prediction as it is now; false without a usable measurement */
static bool measure(mf_mains_t *m, uint32_t idx, int32_t *err)
{
    const mf_zc_slot_t *s = &m->slot[idx % 4];
    bool square = m->stats.shape == MF_ZC_SQUARE;
    uint8_t need = square ? (uint8_t)(1u << (idx & 1)) : 3;
    if (s->idx != idx || (s->have & need) != need) return false;

    uint32_t zero = int_part(m->z - (uint64_t)((int64_t)(m->k - idx) * m->half)) - (uint32_t)m->offset;
    if (square) {
        *err = (int32_t)(s->t[idx & 1] - zero) + (idx & 1 ? -m->width_q6 / 128 : m->width_q6 / 128);
    } else {
        int32_t width = (int32_t)(s->t[1] - s->t[0]);
        if (!right_width(m, width)) {
            m->stats.rejected++;
            return false;
        }
        m->width_q6 += width - m->width_q6 / 64; /* follows with a memory of 64 crossings: the width depends on the mains voltage */
        *err = (int32_t)(s->t[0] - zero) + width / 2;
    }
    return true;
}

static void note_jitter(mf_mains_t *m, int32_t err)
{
    m->jitter_q8 += ((uint32_t)iabs(err) << 8) / 64 - m->jitter_q8 / 64;
}

static void correct(mf_mains_t *m, int32_t err)
{
    m->noise_q8 += ((uint32_t)iabs(err - m->err_avg) << 8) / 64 - m->noise_q8 / 64;
    m->err_avg += (err - m->err_avg) / 2;
    /* A frequency that keeps changing leaves a constant error that grows with n: settle where it is acceptable */
    int32_t moved = 30 * (int32_t)m->us + 2 * (int32_t)(m->noise_q8 >> 8), avg = iabs(m->err_avg);
    if (avg > 3 * moved) m->n = m->n < N_FAST ? m->n : N_FAST;
    else if (avg > moved) m->n -= m->n > N_FAST ? (m->n + 7) / 8 : 0;
    else if (avg < moved / 2 && m->n < N_SLOW) m->n++;

    /* A single odd measurement moves the lamp by at most what the lamp can hide; a loop in a hurry may move more */
    int32_t limit = 40 * (int32_t)m->us * N_SLOW / m->n;
    if (err > limit) err = limit;
    if (err < -limit) err = -limit;

    uint32_t n = m->n, div = n * (n + 1);
    int64_t phase = (int64_t)err * (int32_t)((4 * n - 2) * 65536 / div);
    m->z += (uint64_t)(phase / 2);
    m->pend += phase - phase / 2;
    m->half += (int64_t)err * (int32_t)(6 * 65536 / div) / 2;
    int64_t lo = ((int64_t)m->tick_hz << 15) / HZ_MAX, hi = ((int64_t)m->tick_hz << 15) / HZ_MIN;
    if (m->half < lo) m->half = lo;
    if (m->half > hi) m->half = hi;
}

/* Moves the prediction to the crossing nearest to `start` and evaluates the pair that is complete by now */
static void track(mf_mains_t *m, uint32_t start)
{
    int32_t gap = (int32_t)(start - int_part(m->z)), half = (int32_t)int_part((uint64_t)m->half);
    if (gap > GAP_MAX_S * (int32_t)m->tick_hz || gap < -2 * half) {
        lose_lock(m);
        return;
    }
    int32_t passed = div_round(gap, half);
    if (passed > 0) {
        m->z += (uint64_t)(passed * m->half + m->pend);
        m->pend = 0;
        m->k += (uint32_t)passed;
    }

    /* A clean detector never refreshes foreign_t: keep it from looking like the future after half a counter turn */
    uint32_t age = start - m->foreign_t;
    if (age > m->tick_hz && age < 1u << 31) m->foreign_t = start - m->tick_hz;

    uint32_t pair = (m->k & ~1u) - 2;
    if ((int32_t)(pair - m->pair) <= 0) return;
    m->pair = pair;
    bool alternate = m->stats.shape == MF_ZC_SQUARE || m->every_zero;
    int32_t e0 = 0, e1 = 0;
    bool ok0 = measure(m, pair, &e0), ok1 = alternate && measure(m, pair + 1, &e1);
    bool seen = m->run >= RUN_MIN; /* else the edges may have been lost while interrupts were masked */
    if (seen) m->stats.missed += !ok0 + (alternate && !ok1);
    bool ok = ok0 && (ok1 || !alternate), split = false;
    int32_t far = FAR_US * (int32_t)m->us;
    if (ok && alternate) {
        /* A jump of the mains moves both crossings. When only one is off, its edge was lost and noise took its place */
        int32_t odd = e1 - e0 - m->asym;
        m->asym += m->asym_known ? odd / 8 : odd;
        m->asym_known = true;
        split = iabs(odd) > far;
    }
    if (ok && !split) {
        m->idle -= m->idle > 4 ? 4 : m->idle;
        m->foreign = m->unusable = 0;
        int32_t err = alternate ? (e0 + e1) / 2 : e0;
        if (iabs(err) <= far) m->suspect = 0;
        else if (m->suspect < UINT8_MAX) m->suspect++;
        m->far_off = m->suspect >= 2;
        if (m->suspect == 1) return; /* noise, or the mains jumped: the next pair tells */
        note_jitter(m, e0 + m->asym / 2);
        if (alternate) note_jitter(m, e1 - m->asym / 2);
        correct(m, err);
    } else if (seen) {
        if (split && m->suspect < UINT8_MAX) m->suspect++; /* the mains can also jump between the two */
        m->idle += 2;
        if (m->unusable < UINT8_MAX) m->unusable++;
        /* More than the pulses of one odd mains cycle, which can lie in two pairs. A split pair is no jump: when one
         * crossing moves for good, `asym` follows. */
        bool jumped = !ok && m->unusable >= 2 && m->foreign >= (alternate ? 3 : 2);
        if (m->idle >= LOST_HALVES || jumped) lose_lock(m);
    }
}

/* Length of the cycle that starts at `next`, so that it ends on a predicted zero */
static uint32_t steer(mf_mains_t *m, uint32_t next)
{
    int32_t half = (int32_t)int_part((uint64_t)m->half), us = (int32_t)m->us, q = (int32_t)m->quantum;
    int32_t ahead = div_round((int32_t)(next - int_part(m->z)), half);
    uint64_t zero = m->z + (uint64_t)(ahead * m->half + (ahead > 0 ? m->pend : 0));
    int32_t late = (int32_t)(next - int_part(zero));
    int32_t len = (int32_t)(int_part(zero + (uint64_t)m->half) - next);

    if (iabs(late) <= ALIGN_US * us) m->aligned = true;
    if (iabs(late) > MISALIGN_US * us || m->far_off) m->aligned = false;
    if (m->aligned) {
        /* Spread corrections thinly: while interrupts are masked, the hardware repeats this cycle and what is in it */
        int32_t slew = iabs(late) / 16;
        if (slew > SLEW_US * us) slew = SLEW_US * us;
        if (slew < q) slew = q;
        if (len > half + slew) len = half + slew;
        if (len < half - slew) len = half - slew;
    } else if (len > half + half * 9 / 20) { /* the timer cannot count much further: take the zero before */
        len -= half;
    }
    return (uint32_t)((len + q / 2) / q * q);
}

/* ---- entry points ---- */

void mf_mains_edge(mf_mains_t *m, uint32_t t, bool rising)
{
    m->stats.edges++;
    if (m->tracking) track_edge(m, t, rising);
    else acq_add(m, t, rising);
}

void mf_mains_gate(mf_mains_t *m, int gate, bool on, uint32_t fire)
{
    m->opens[gate][0] = m->opens[gate][1];
    m->opens[gate][1] = on ? m->start + m->len + fire : m->start - m->tick_hz; /* off: long ago */
}

mf_mains_cycle_t mf_mains_cycle(mf_mains_t *m, uint32_t start, uint32_t cur_len)
{
    /* The measured start is only good to one timer count. Both timers share a clock, so adding up lengths is exact. */
    uint32_t sum = m->start + m->len;
    if (m->start_valid && iabs((int32_t)(start - sum)) <= 2 * (int32_t)m->quantum) {
        start = sum;
        if (m->run < UINT8_MAX) m->run++;
    } else {
        m->run = 0;
    }
    m->start = start;
    m->len = cur_len;
    m->start_valid = true;

    if (!m->tracking) try_lock(m);
    if (m->tracking) track(m, start);

    mf_mains_cycle_t c = {.next_len = m->tick_hz / 100 / m->quantum * m->quantum};
    if (m->tracking) {
        c.next_len = steer(m, start + cur_len);
        c.fire_ok = m->aligned;

        uint32_t half = int_part((uint64_t)m->half);
        if (m->aligned && m->last_len) {
            uint32_t step = (uint32_t)iabs((int32_t)(c.next_len - m->last_len));
            m->step_q8 += (step << 8) / 64 - m->step_q8 / 64;
        }
        m->last_len = m->aligned ? c.next_len : 0;
        m->stats.mains_mhz = (uint32_t)((uint64_t)m->tick_hz * 500 / half);
        m->stats.pulse_us = m->stats.shape == MF_ZC_PULSE ? (uint32_t)m->width_q6 / 64 / m->us : 0;
        m->stats.jitter_ns = m->jitter_q8 * 125 / 32 / m->us;
        m->stats.step_ns = m->step_q8 * 125 / 32 / m->us;
    }
    m->stats.locked = c.fire_ok;
    return c;
}
