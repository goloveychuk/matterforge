/*
 * Mains tracking and phase-cut scheduling of the AC dimmer. Plain C with no ESP-IDF dependency, so
 * firmware/core/test/host covers it on the build machine; hal_ac_dimmer.c is the MCPWM driver around it.
 *
 * How the pieces fit: one MCPWM timer runs one cycle per mains half cycle, with count 0 on the mains zero crossing. The
 * gate pulses are compare events of that timer, so the hardware repeats the last schedule when the CPU is late (flash
 * writes, radio). Software only steers: once per cycle it picks the length of the next cycle from filtered zero-cross
 * edges. An edge therefore never moves a gate pulse directly.
 *
 * Time is a free-running uint32_t tick counter (the MCPWM capture timer: 80 MHz on ESP32-C6, 48 MHz on ESP32-H2) that
 * wraps within a minute; only differences are meaningful. Functions marked [ISR] run in one interrupt context, never
 * concurrently, in bounded time and without floating point. [task] functions may use float.
 */
#pragma once

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ---- Mains tracker ---- */

typedef enum {
    MF_ZC_UNKNOWN = 0,
    MF_ZC_PULSE = 1,  /* a pulse centred on each (or every second) zero crossing: the zero is its midpoint */
    MF_ZC_SQUARE = 2, /* the level toggles at each zero crossing: every edge is a zero */
} mf_zc_shape_t;

typedef struct {
    bool locked;              /* tracking and aligned: the outputs may fire */
    uint8_t shape;            /* mf_zc_shape_t */
    uint32_t mains_mhz;       /* mains frequency in mHz (50000 = 50 Hz), 0 before the first lock */
    uint32_t pulse_us;        /* width of the zero-cross pulse, 0 for MF_ZC_SQUARE */
    uint32_t jitter_ns;       /* average |measured - predicted| zero crossing: detector noise, before filtering and
                                 without a constant difference between positive and negative half cycles */
    uint32_t step_ns;         /* average cycle-to-cycle change of the gate time base: what a lamp can see */
    uint32_t edges;           /* totals since init */
    uint32_t rejected;        /* edges outside the expected window, or pulses of the wrong width */
    uint32_t missed;          /* expected zero crossings without a usable measurement */
    uint32_t lock_losses;
} mf_mains_stats_t;

typedef struct {
    bool fire_ok;      /* the next cycle is aligned with the mains: gates may fire in it */
    uint32_t next_len; /* length of the next timer cycle in ticks, a multiple of `quantum` */
} mf_mains_cycle_t;

/* The best edges seen for one zero crossing */
typedef struct {
    uint32_t idx;  /* crossing number */
    uint32_t t[2]; /* leading / trailing edge of the pulse, or rising / falling edge of a square signal */
    int32_t err[2];
    uint8_t have;  /* bit per t[] */
    uint8_t by_gate; /* bits of `have` that can be noise of a gate that had just opened */
} mf_zc_slot_t;

/* Edges the driver passes on per timer cycle, against interrupt storms. A clean detector gives 1 or 2. Contact bounce on
 * both pulses of a mains cycle that share a timer cycle, plus noise from the gates, came to more than 16. */
#ifndef MF_EDGES_PER_CYCLE_MAX
#define MF_EDGES_PER_CYCLE_MAX 32
#endif

#define MF_ACQ_EDGES 32
#define MF_MAINS_GATES 3

typedef struct {
    uint32_t tick_hz;
    uint32_t quantum;
    int32_t offset;
    mf_mains_stats_t stats;

    /* private */
    uint32_t us; /* ticks per microsecond */

    /* searching: the latest level changes, with the new level in bit 0 */
    uint32_t acq[MF_ACQ_EDGES];
    uint32_t acq_last; /* latest edge that belongs to the newest one */
    uint8_t acq_n;

    /* tracking: crossing number k is predicted at time z, the following ones `half` apart */
    bool tracking;
    bool every_zero;  /* MF_ZC_PULSE: a pulse at every crossing, else only at the even ones */
    bool lead_rising; /* MF_ZC_PULSE: the pulse is high */
    uint32_t k;
    uint64_t z;       /* Q16 ticks, integer part modulo 2^32 */
    int64_t half;     /* Q16 ticks */
    int64_t pend;     /* second half of the last phase correction, due at the next crossing */
    int32_t width_q6; /* pulse width, or by how much the high half of a square signal was too long when it locked (`asym` follows from there) */
    int32_t err_avg;  /* signed average of the phase error: large only when the loop is too slow for the mains */
    uint32_t noise_q8; /* average deviation from err_avg */
    uint32_t pair;    /* first crossing of the last evaluated pair */
    uint16_t n;       /* loop memory in mains cycles: sets both gains */
    uint16_t idle;    /* half cycles without a usable pair of crossings, paid back by usable ones */
    int32_t asym;     /* average of how much later the second crossing of a pair is measured than the first */
    bool asym_known;
    bool far_off;     /* the error is too large to keep firing */
    uint8_t suspect;  /* consecutive pairs that may show a jump of the mains */
    uint8_t unusable; /* consecutive pairs without a measurement */
    uint8_t foreign;  /* good pulses in the wrong place since the last usable pair: the mains jumped */
    bool foreign_open; /* the latest rejected edge, at foreign_t, can be the start of one */
    uint32_t foreign_t;
    mf_zc_slot_t slot[4];
    uint32_t opens[MF_MAINS_GATES][2]; /* gate-on in the running and in the next cycle */

    /* the timer */
    bool aligned;
    bool start_valid;
    uint8_t run;      /* consecutive cycles seen without a gap, saturating */
    uint32_t start, len;
    uint32_t last_len;
    uint32_t jitter_q8, step_q8;
} mf_mains_t;

/* tick_hz: capture timer rate. quantum: capture ticks per PWM timer count. offset_us: added to every measured zero. */
void mf_mains_init(mf_mains_t *m, uint32_t tick_hz, uint32_t quantum, int32_t offset_us);

/* [ISR] One hardware-timestamped edge of the zero-cross input. Edges arrive in time order per polarity, but a rising
 * and a falling edge that were both pending may be delivered in either order. */
void mf_mains_edge(mf_mains_t *m, uint32_t t, bool rising);

/* [ISR] Once per timer cycle, soon after count 0. start: capture time of count 0 of the running cycle. cur_len: length
 * of the running cycle. The result applies to the cycle that begins at start + cur_len. Calls can be missing for up to
 * seconds while interrupts are masked; the timer then repeats cur_len, and `start` is always freshly measured. */
mf_mains_cycle_t mf_mains_cycle(mf_mains_t *m, uint32_t start, uint32_t cur_len);

/* [ISR] After mf_mains_cycle(), for every gate in use: whether it opens in the next cycle, and how long after its start */
void mf_mains_gate(mf_mains_t *m, int gate, bool on, uint32_t fire);

/* ---- Phase cut: brightness -> gate pulse ---- */

#define MF_GATE_FIRE_MIN_US  100 /* earliest gate-on after the zero: below it the TRIAC has no voltage to latch on */
#define MF_GATE_END_GUARD_US 800 /* gate-off before the next zero: a pulse can never reach into the next half cycle */
#define MF_GATE_MIN_PULSE_US 200 /* shortest gate pulse */

typedef struct {
    uint32_t min_power, max_power; /* Q16 fraction of full resistive power at the lowest / full brightness */
    uint32_t ramp_ms;              /* full 0..100 % conduction sweep */
    uint32_t boost_ms, boost_power;
} mf_phasecut_cfg_t;

typedef struct {
    bool on;       /* false: keep the gate off for the whole cycle */
    uint32_t fire; /* gate-on, ticks after the zero crossing */
    uint32_t end;  /* gate-off, ticks after the zero crossing */
} mf_gate_t;

typedef struct {
    uint32_t tick_hz;
    volatile uint32_t target; /* conduction Q16, 0 = off: the only field shared between task and ISR */

    /* private: fixed after init */
    uint32_t min_power, max_power;
    uint32_t bottom;      /* conduction at min_power, Q24 */
    uint32_t boost;       /* conduction during the start boost, Q24 */
    uint32_t ramp_ticks, boost_ticks;
    /* private: ISR */
    uint32_t cur;         /* conduction Q24, 0 = off */
    uint32_t boost_left;  /* ticks */
} mf_phasecut_t;

/* [task] Conduction fraction (Q16 of the half cycle) that delivers power_q16: the inverse of
 * P(u) = u - sin(2*pi*u) / (2*pi). Monotonic; 0 -> 0, 65535 -> 65535. */
uint32_t mf_phasecut_conduction(uint32_t power_q16);

void mf_phasecut_init(mf_phasecut_t *p, const mf_phasecut_cfg_t *cfg, uint32_t tick_hz);
/* [task] brightness_q16: 0 = off, 1..65535 = min_power..max_power, linear in power. May run concurrently with
 * mf_phasecut_step(). */
void mf_phasecut_set(mf_phasecut_t *p, uint32_t brightness_q16);
/* [ISR] Once per timer cycle: advances the ramp by one half cycle and returns the gate pulse for a half cycle of
 * `half` ticks. fire_ok false turns the gate off at once; when it returns the output starts again from the bottom. */
mf_gate_t mf_phasecut_step(mf_phasecut_t *p, uint32_t half, bool fire_ok);

#ifdef __cplusplus
}
#endif
