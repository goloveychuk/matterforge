/* Host test of mf_mains.c (AC dimmer timing) in the simulator of dimmer_sim.h. */
#include <stdio.h>

#include "dimmer_sim.h"

static int s_checks, s_failures;
static const char *s_case = "";

#define CHECK(cond, ...)                                              \
    do {                                                              \
        s_checks++;                                                   \
        if (!(cond)) {                                                \
            s_failures++;                                             \
            printf("FAIL %s: %s (line %d): ", s_case, #cond, __LINE__); \
            printf(__VA_ARGS__);                                      \
            printf("\n");                                             \
        }                                                             \
    } while (0)

static const struct {
    uint32_t hz, quantum;
} k_chips[] = {{80000000, 20}, {48000000, 12}}; /* ESP32-C6, ESP32-H2 */

static sim_out_t s_out;

/* 50 Hz, a 1.2 ms pulse and a lamp held at 5 % power */
static sim_cfg_t base(int chip)
{
    return (sim_cfg_t){
        .tick_hz = k_chips[chip].hz, .quantum = k_chips[chip].quantum, .seconds = 20, .width_us = 1200, .phase = rnd(),
        .ppm = 15, .t0 = (int64_t)rnd32(), .pc = {.min_power = 3277, .max_power = 65535, .ramp_ms = 400}, .brightness = 1};
}

/* Runs a case; what no input may ever cause is checked here. Returns what the lamp sees from `from` on. */
static seen_t run(const char *name, const sim_cfg_t *c, double from)
{
    s_case = name;
    sim_run(c, &s_out);
    CHECK(s_out.overlaps == 0, "%d gate pulses touch a zero crossing", s_out.overlaps);
    CHECK(s_out.bad_len == 0, "%d impossible cycle lengths", s_out.bad_len);
    return seen(&s_out, from, c->seconds - 0.05);
}

static void report(const char *name, const sim_cfg_t *c, seen_t s)
{
    if (c->tick_hz == 80000000)
        printf("  %-30s %5.0f ms  %5.2f %5.2f us  %5.1f us  %5.2f %5.2f %%\n", name, s_out.first_on * 1e3, s.step_rms,
               s.step_max, s.delay_max, s.vis_rms, s.vis_max);
}

/* ---- tracking ---- */

static void test_lock(int chip)
{
    for (int i = 0; i < 48; i++) {
        sim_cfg_t c = base(chip);
        c.seconds = 1;
        c.hz = (double[]){50, 60, 45.5, 64.5}[i % 4];
        c.phase = i / 48.0;
        c.noise_us = 5;
        c.square = i % 3 == 1;
        c.second_only = i % 3 == 2;
        c.active_low = i & 1;
        c.asym_us = c.square ? (i & 4 ? 1000 : -1000) : c.second_only ? 0 : 60;
        c.width_us = (double[]){150, 1200, 3500}[i / 3 % 3];
        if (i % 5 == 0) c.t0 = 0xffffffffll - chip * 1000 - (int64_t)(0.2 * c.tick_hz); /* the counter wraps soon */
        seen_t s = run("lock", &c, 0.35);
        CHECK(s_out.first_on >= 0 && s_out.first_on < 0.3, "variant %d locks after %.3f s", i, s_out.first_on);
        CHECK(s.dark == 0 && s.step_max < 6, "variant %d: dark %d, step %.2f us", i, s.dark, s.step_max);
        CHECK(fabs(s_out.stats.mains_mhz / 1000.0 - c.hz) < 0.02, "variant %d: %u mHz", i, s_out.stats.mains_mhz);
        CHECK(s_out.stats.shape == (c.square ? MF_ZC_SQUARE : MF_ZC_PULSE), "variant %d: shape", i);
    }
}

static void test_steady(int chip)
{
    sim_cfg_t clean = base(chip);
    seen_t q = run("clean signal", &clean, 3);
    CHECK(q.dark == 0 && q.step_max < 0.2, "more than the rounding of the timer: step %.2f us", q.step_max);
    report("clean signal", &clean, q);

    for (int i = 0; i < 3; i++) {
        static const char *const k_names[] = {"steady, 2 % power", "steady, 5 % power", "steady, 10 % power"};
        sim_cfg_t c = base(chip);
        c.pc.min_power = (uint32_t[]){1311, 3277, 6554}[i];
        c.noise_us = 10;
        c.asym_us = 100;
        c.seconds = 60;
        seen_t s = run(k_names[i], &c, 3);
        CHECK(s.dark == 0, "%d dark half cycles", s.dark);
        CHECK(fabs(s.power - c.pc.min_power / 65535.0) < 0.02 * s.power, "power %.4f", s.power);
        CHECK(s.step_rms < 0.3 && s.step_max < 0.6, "step rms %.2f max %.2f us", s.step_rms, s.step_max);
        CHECK(s_out.stats.jitter_ns > 5000 && s_out.stats.jitter_ns < 15000, "jitter_ns %u for 10 us of noise",
              s_out.stats.jitter_ns);
        /* The largest of a minute depends on the random numbers: at 2 % it is 0.74 % as a rule, and 1.11 % in 1 of 1200 */
        CHECK(s.vis_rms < 0.3 && s.vis_max < (i ? 1.0 : 1.2), "visible rms %.2f max %.2f %%", s.vis_rms, s.vis_max);
        report(k_names[i], &c, s);
    }
}

/* Detectors that see positive and negative half cycles differently */
static void test_asymmetry(int chip)
{
    for (int i = 0; i < 8; i++) {
        sim_cfg_t c = base(chip);
        c.noise_us = 10;
        c.asym_us = (i & 1 ? -1 : 1) * (100 + 35 * i);
        seen_t s = run("asymmetric pulses", &c, 3);
        CHECK(s_out.first_on >= 0 && s_out.first_on < 0.3, "%.0f us: on after %.2f s", c.asym_us, s_out.first_on);
        CHECK(s.dark == 0 && s.step_max < 0.6 && s.vis_rms < 0.3, "%.0f us: dark %d, step %.2f us", c.asym_us, s.dark, s.step_max);

        c.width_us = 250; /* a bounce at the end of a pulse is about as far from the zero as its start */
        c.chatter = 3;
        s = run("asymmetric pulses that chatter", &c, 3);
        CHECK(s.dark == 0 && s_out.stats.lock_losses == 0, "%.0f us: dark %d, lost %u", c.asym_us, s.dark, s_out.stats.lock_losses);

        /* both pulses of a mains cycle in one timer cycle, with everything that makes extra edges */
        c.asym_us = i & 1 ? -350 : 350;
        c.width_us = 440 + 10 * i;
        c.chatter = 1;
        c.fire_burst = 4;
        c.burst_us = 20;
        c.latency_us = 15;
        s = run("asymmetric, bounce and gate noise", &c, 3);
        CHECK(s.dark == 0 && s_out.stats.lock_losses == 0, "%.0f us: dark %d, lost %u", c.asym_us, s.dark, s_out.stats.lock_losses);

        c = base(chip); /* an optocoupler that conducts for 30 % of the time, or for 70 % */
        c.noise_us = 10;
        c.square = true;
        c.asym_us = (i & 1 ? -1 : 1) * (1600 + 100 * i);
        s = run("square, uneven duty", &c, 3);
        CHECK(s.dark == 0 && fabs(s.power - 0.05) < 0.002, "%.0f us: dark %d, power %.3f", c.asym_us, s.dark, s.power);

        c = base(chip);
        c.noise_us = 10;
        c.shift_at = 5;
        c.shift_us = (i & 1 ? -1 : 1) * (200 + 80 * i);
        s = run("one crossing moves for good", &c, 3);
        /* beyond 500 us the middle of the two moves by more than FAR_US, as if the mains did: a short pause is right */
        CHECK(s.dark <= (fabs(c.shift_us) < 500 ? 0 : 10) && s_out.stats.lock_losses == 0, "%.0f us: dark %d, lost %u", c.shift_us,
              s.dark, s_out.stats.lock_losses);
    }
}

/* An edge of a square signal drifts through the moment the gate opens, and the gate disturbs the input: the tracker must
 * not take the spike for the edge, because then it follows itself */
static void test_edge_meets_gate(int chip)
{
    for (int i = 0; i < 12; i++) {
        double drift = (double[]){5, 10, 20, 40, 80, 160}[i / 2], sign = i & 1 ? -1 : 1;
        sim_cfg_t c = base(chip);
        c.pc.min_power = 1311; /* 2 %: the gate opens 1450 us before the zero */
        c.noise_us = 10;
        c.square = true;
        c.asym_us = sign * 1250;
        c.drift_us_s = sign * drift;
        c.seconds = 5 + 400 / drift;
        c.fire_burst = 1;
        c.burst_us = 20;
        seen_t s = run("square edge meets the gate", &c, c.seconds - 2);
        CHECK(s.dark == 0 && fabs(s.power - 0.02) < 0.0005, "%.0f us/s: dark %d, power %.4f", c.drift_us_s, s.dark, s.power);
        CHECK(s_out.stats.lock_losses == 0, "%.0f us/s: lost %u", c.drift_us_s, s_out.stats.lock_losses);
        s = seen(&s_out, 3, c.seconds - 0.1); /* also while they meet */
        CHECK(s.dark == 0 && s.delay_max < 30, "%.0f us/s: dark %d, moved %.1f us", c.drift_us_s, s.dark, s.delay_max);
        if (!i) report("square edge meets the gate", &c, s);
    }
}

/* At high brightness the gates open while the zero-cross pulse still lasts, or near an edge of an uneven square signal */
static void test_early_gates(int chip)
{
    for (int i = 0; i < 9; i++) {
        sim_cfg_t c = base(chip);
        c.pc.max_power = 65535;
        c.brightness = 65535;
        c.noise_us = 10;
        c.width_us = 200 + 50 * i;
        c.chatter = 3;
        c.fire_burst = i & 1;
        seen_t s = run("bouncing pulses, full power", &c, 3);
        CHECK(s.dark == 0 && s_out.stats.lock_losses == 0, "%.0f us: dark %d, lost %u", c.width_us, s.dark, s_out.stats.lock_losses);
    }
    for (int i = 0; i < 16; i++) {
        sim_cfg_t c = base(chip);
        c.brightness = 65535;
        c.pc.max_power = 62259; /* 95 %: 1970 us after the zero */
        c.noise_us = 10;
        c.square = true;
        c.asym_us = (i & 1 ? -1 : 1) * 2100;
        c.fire_burst = 1;
        c.burst_us = 20;
        c.gate2_us = 40 + 20 * i;
        seen_t s = run("square, two gates near an edge", &c, 3);
        CHECK(s.dark == 0 && s.delay_max < 30 && s_out.stats.lock_losses == 0, "second gate %.0f us later: dark %d, moved %.1f us, lost %u",
              c.gate2_us, s.dark, s.delay_max, s_out.stats.lock_losses);
    }
    for (int i = 0; i < 40; i++) { /* the edge comes right after the first gate, the second gate opens much later */
        sim_cfg_t c = base(chip);
        c.brightness = 65535;
        c.pc.max_power = 62259;
        c.noise_us = 10;
        c.square = true;
        c.asym_us = (i & 1 ? -1 : 1) * (1980 + 10 * (i / 2 % 10));
        c.fire_burst = 1;
        c.burst_us = 20;
        c.gate2_us = 240 + 20 * i;
        seen_t s = run("square, edge right after a gate", &c, 3);
        CHECK(s.dark == 0 && s.delay_max < 30 && s_out.stats.lock_losses == 0,
              "edge at %.0f us, second gate %.0f us later: dark %d, moved %.1f us, lost %u", c.asym_us, c.gate2_us, s.dark,
              s.delay_max, s_out.stats.lock_losses);
    }
}

/* Input faults that must leave the lamp as steady as a clean signal does */
static void test_faults(int chip)
{
    for (int i = 0; i < 12; i++) {
        static const char *const k_names[] = {"60 Hz, edge noise, active low", "square, edges 700 us apart",
                                              "pulse at every second zero", "10 % missing pulses", "200 spurious pulses/s",
                                              "chatter on every edge", "noise at the gate edge", "pulse width drift",
                                              "40 ms flash writes, 2 per s", "square, edges drift", "10 % ragged pulses",
                                              "every second zero, 10 % ragged"};
        sim_cfg_t c = base(chip);
        c.noise_us = 10;
        switch (i) {
        case 0: c.hz = 60, c.edge_noise_us = 5, c.active_low = true; break;
        case 1: c.square = true, c.asym_us = 700; break;
        case 2: c.second_only = true; break;
        case 3: c.p_miss = 0.1, c.asym_us = 100; break;
        case 4: c.spurious_hz = 200; break;
        case 5: c.chatter = 3; break;
        case 6: c.fire_burst = 4; break;
        case 7: c.drift_us_s = 40; break;
        case 8: c.mask_every_s = 0.5, c.mask_for_s = 0.04, c.asym_us = 100; break;
        case 9: c.square = true, c.asym_us = -800, c.drift_us_s = 80; break;
        case 10: c.p_ragged = 0.1; break;
        case 11: c.p_ragged = 0.1, c.second_only = true; break;
        }
        seen_t s = run(k_names[i], &c, 4);
        CHECK(s_out.first_on >= 0 && s_out.first_on < 2, "on after %.2f s", s_out.first_on);
        CHECK(s.dark == 0 && s_out.stats.lock_losses == 0, "dark %d, lost %u", s.dark, s_out.stats.lock_losses);
        CHECK(s.step_rms < 0.3 && s.step_max < 1.0, "step rms %.2f max %.2f us", s.step_rms, s.step_max);
        CHECK(s.vis_rms < 0.35 && s.vis_max < 1.6, "visible rms %.2f max %.2f %%", s.vis_rms, s.vis_max);
        if (i == 8) CHECK(s_out.stats.missed <= 3, "%u crossings counted as missed", s_out.stats.missed);
        report(k_names[i], &c, s);
    }
}

static void test_masked(int chip)
{
    static const struct {
        const char *name;
        double seconds, moved_us;
    } k[] = {{"interrupts masked 50 ms", 0.05, 10}, {"interrupts masked 300 ms", 0.3, 25}, {"interrupts masked 1.5 s", 1.5, 90}};
    for (int i = 0; i < 3; i++) {
        for (int n = 0; n < 5; n++) {
            sim_cfg_t c = base(chip);
            c.noise_us = 10;
            c.asym_us = 100;
            double at = 8 + rnd() * 0.02;
            c.masked[0] = (span_t){at, at + k[i].seconds};
            seen_t s = run(k[i].name, &c, 3);
            CHECK(s.dark == 0 && s_out.stats.lock_losses == 0, "dark %d, lost %u", s.dark, s_out.stats.lock_losses);
            CHECK(s.delay_max < k[i].moved_us && s.step_max < 3.6, "moved %.1f us, step %.2f us", s.delay_max, s.step_max);
            CHECK(s_out.stats.missed < 6, "%u crossings counted as missed", s_out.stats.missed);
            if (!n) report(k[i].name, &c, s);
        }
    }
}

static void test_mains_moves(int chip)
{
    sim_cfg_t c = base(chip);
    c.noise_us = 10;
    c.hz_per_s = 0.002;
    c.ramp = (span_t){5, 20};
    seen_t s = run("mains drifts 2 mHz/s", &c, 3);
    CHECK(s.dark == 0 && s.delay_max < 25 && s.vis_rms < 0.4, "dark %d, moved %.1f us, visible %.2f %%", s.dark,
          s.delay_max, s.vis_rms);
    report("mains drifts 2 mHz/s", &c, s);

    c.hz_per_s = -0.02;
    s = run("mains drifts 20 mHz/s", &c, 3);
    CHECK(s.dark == 0 && s.delay_max < 100, "dark %d, moved %.1f us", s.dark, s.delay_max);
    report("mains drifts 20 mHz/s", &c, s);

    c.ramp = (span_t){0};
    c.step_at = 8;
    c.seconds = 12;
    for (int i = 0; i < 12; i++) {
        c.step_hz = (i & 1 ? -1 : 1) * (0.05 + 0.05 * i / 2);
        c.phase = rnd();
        s = run("mains jumps up to 0.3 Hz", &c, 10.5);
        CHECK(s.dark == 0 && s.step_max < 1.0, "%.2f Hz, not settled after 2.5 s: dark %d, step %.2f us", c.step_hz, s.dark,
              s.step_max);
    }
}

/* Another source takes over (generator, UPS), with any phase. What fires in the first few half cycles cannot be right,
 * because the pulses are planned one cycle ahead; after that the lamp has to stay off until the tracker has locked. */
static void test_takeover(int chip)
{
    for (int i = 0; i < 60; i++) {
        sim_cfg_t c = base(chip);
        c.noise_us = 10;
        c.seconds = 8;
        c.step_at = 4;
        c.step_hz = 4 * rnd() - 2;
        c.step_phase = i % 3 ? rnd() : 0;
        c.square = i % 5 == 4;
        c.second_only = i % 5 == 3;
        c.asym_us = c.square ? 500 : 0;
        s_case = "source takeover";
        sim_run(&c, &s_out);
        seen_t s = seen(&s_out, 6, 7.9);
        CHECK(s_out.overlaps <= (fabs(c.step_hz) < 1 ? 9 : 24), "%.2f Hz, phase %.2f: %d pulses touch a zero", c.step_hz, c.step_phase, s_out.overlaps);
        CHECK(s.dark == 0 && s.step_max < 4 && fabs(s.power - 0.05) < 0.006,
              "%.2f Hz, phase %.2f: after 2 s dark %d, step %.2f us, power %.3f", c.step_hz, c.step_phase, s.dark, s.step_max,
              s.power);
    }
}

/* The pulses of the new source lie just where edges are no longer accepted: some have one edge inside and one outside */
static void test_takeover_at_window(int chip)
{
    for (int i = 0; i < 40; i++) {
        sim_cfg_t c = base(chip);
        c.noise_us = 10;
        c.seconds = 6;
        c.step_at = 4;
        c.step_phase = (i & 1 ? 0.9 : 0.1) + 0.002 * (rnd() - 0.5);
        s_case = "source takeover at the edge window";
        sim_run(&c, &s_out);
        CHECK(s_out.overlaps <= 9, "phase %.4f: %d pulses touch a zero", c.step_phase, s_out.overlaps);
    }
}

/* A square signal whose edges have drifted since the lock: the pulses of the new source are as wide as these are now */
static void test_takeover_after_drift(int chip)
{
    for (int i = 0; i < 4; i++) {
        sim_cfg_t c = base(chip);
        c.noise_us = 10;
        c.square = true;
        c.asym_us = -800;
        c.drift_us_s = 80;
        c.step_at = 15 + i;
        c.step_phase = 0.3 + 0.1 * i;
        c.seconds = c.step_at + 2;
        s_case = "source takeover after a drift";
        sim_run(&c, &s_out);
        CHECK(s_out.overlaps <= 9, "phase %.1f: %d pulses touch a zero", c.step_phase, s_out.overlaps);
    }
}

/* One edge of a square signal has just moved, then another source takes over: its pulses are as wide as the last ones */
static void test_takeover_after_shift(int chip)
{
    for (int i = 0; i < 16; i++) {
        sim_cfg_t c = base(chip);
        c.noise_us = 10;
        c.square = true;
        c.asym_us = 300;
        c.shift_at = 4;
        c.shift_us = i & 1 ? 600 : -600;
        c.step_at = 4.3 + 0.1 * (i / 8);
        c.step_phase = 0.2 + 0.08 * (i % 8);
        c.seconds = 7;
        s_case = "source takeover after a shift";
        sim_run(&c, &s_out);
        CHECK(s_out.overlaps <= 9, "phase %.2f, %.0f us: %d pulses touch a zero", c.step_phase, c.shift_us, s_out.overlaps);
    }
}

/* A takeover after a long time with a clean detector: no rejected edge has refreshed anything for half a counter turn */
static void test_late_takeover(int chip)
{
    for (int i = 0; i < 6; i++) {
        sim_cfg_t c = base(chip);
        c.step_at = 2147483648.0 / c.tick_hz + 5 + i;
        c.step_phase = 0.2 + 0.1 * i;
        c.seconds = c.step_at + 4;
        s_case = "source takeover after a long clean run";
        sim_run(&c, &s_out);
        seen_t s = seen(&s_out, c.step_at + 2, c.seconds - 0.1);
        CHECK(s_out.overlaps <= 9, "phase %.2f: %d pulses touch a zero", c.step_phase, s_out.overlaps);
        CHECK(s.dark == 0, "phase %.2f: %d dark half cycles after 2 s", c.step_phase, s.dark);
    }
}

/* Faults that come together. None of them may switch the lamp off: every restart is a visible blink */
static void test_combined_faults(int chip)
{
    for (int i = 0; i < 9; i++) {
        static const char *const k_names[] = {"narrow pulse, gate noise, masks", "square, 0.5 % missed, gate noise",
                                              "second only, missed, gate noise", "chatter and wide gate noise",
                                              "narrow, 50 us gate noise, missed", "active low, gate noise, masks",
                                              "square, 3 % missed, gate noise", "odd cycle, 0.6 ms late",
                                              "odd cycle, 3 ms late"};
        sim_cfg_t c = base(chip);
        c.noise_us = 5;
        c.seconds = 60;
        c.pc.min_power = 1311; /* 2 %: the gate edge is within the window of the next crossing */
        switch (i) {
        case 0: c.width_us = 150, c.fire_burst = 1, c.burst_us = 50, c.mask_every_s = 0.5, c.mask_for_s = 0.04; break;
        case 1: c.square = true, c.asym_us = 500, c.p_miss = 0.005, c.fire_burst = 1; break;
        case 2: c.second_only = true, c.width_us = 600, c.p_miss = 0.005, c.fire_burst = 2, c.burst_us = 20; break;
        case 3: c.chatter = 2, c.fire_burst = 2, c.burst_us = 60; break;
        case 4: c.width_us = 150, c.fire_burst = 2, c.burst_us = 50, c.p_miss = 0.01; break;
        case 5: c.active_low = true, c.width_us = 200, c.fire_burst = 1, c.burst_us = 60, c.mask_every_s = 0.4, c.mask_for_s = 0.03; break;
        case 6: c.square = true, c.asym_us = 500, c.p_miss = 0.03, c.fire_burst = 1; break;
        case 7: c.odd_us = 600; break;
        case 8: c.odd_us = 3000; break;
        }
        seen_t s = run(k_names[i], &c, 3);
        CHECK(s.dark == 0 && s_out.stats.lock_losses == 0, "dark %d, lost %u", s.dark, s_out.stats.lock_losses);
        CHECK(s.step_max < 1 && s.vis_rms < 0.5, "step max %.2f us, visible rms %.2f %%", s.step_max, s.vis_rms);
        report(k_names[i], &c, s);
    }
}

/* Both edges of a narrow pulse wait for one late interrupt, which delivers them in any order */
static void test_edge_order(int chip)
{
    for (int i = 0; i < 24; i++) {
        sim_cfg_t c = base(chip);
        c.width_us = (double[]){100, 150, 220}[i % 3];
        c.active_low = i & 1;
        c.latency_us = 300;
        c.seconds = 3;
        seen_t s = run("late interrupts while locking", &c, 1.5);
        CHECK(s_out.first_on >= 0 && s_out.first_on < 0.6 && s.dark == 0, "variant %d locks after %.2f s, dark %d", i,
              s_out.first_on, s.dark);
    }
}

static void test_signal_loss(int chip)
{
    for (int i = 0; i < 4; i++) { /* the counter turns more than halfway between a stray pulse and the mains */
        sim_cfg_t c = base(chip);
        c.stray_at = 0.5;
        c.loss = (span_t){0, 0.5 + (0.55 + 0.1 * i) * 4294967296.0 / c.tick_hz};
        c.seconds = c.loss.to + 1;
        s_case = "mains long after a stray pulse";
        sim_run(&c, &s_out);
        CHECK(s_out.first_on >= 0 && s_out.first_on < c.loss.to + 0.3, "on %.2f s after the mains", s_out.first_on - c.loss.to);
    }
    sim_cfg_t c = base(chip);
    c.noise_us = 10;
    c.loss = (span_t){6, 8};
    run("signal loss", &c, 3);
    seen_t before = seen(&s_out, 3, 6), during = seen(&s_out, 6.7, 8), after = seen(&s_out, 8.4, 19.9);
    CHECK(before.dark == 0 && during.dark == during.n && after.dark == 0, "dark %d, %d of %d, %d", before.dark,
          during.dark, during.n, after.dark);
    CHECK(s_out.stats.lock_losses == 1, "%u losses", s_out.stats.lock_losses);

    c = base(chip);
    c.loss = (span_t){6, 6.3};
    c.noise_us = 10;
    seen_t s = run("short signal loss", &c, 3);
    CHECK(s.dark == 0 && s.delay_max < 25, "dark %d, moved %.1f us", s.dark, s.delay_max);

    c = base(chip);
    c.garbage = (span_t){0, 60};
    c.seconds = 60;
    run("garbage", &c, 0);
    CHECK(s_out.first_on < 0, "fired after %.2f s", s_out.first_on);

    c.garbage = (span_t){0, 5};
    c.seconds = 10;
    s = run("garbage, then a signal", &c, 5.5);
    CHECK(s_out.first_on > 5 && s.dark == 0, "first pulse at %.2f s, dark %d", s_out.first_on, s.dark);

    /* The detector changes under a running lock: it has to notice by itself and start over */
    c = base(chip);
    c.garbage = (span_t){5, 8};
    s = run("garbage in between", &c, 9);
    CHECK(s.dark == 0, "%d dark half cycles afterwards", s.dark);
}

/* Any order and timing of calls: no undefined behaviour (sanitizers), and nothing the hardware cannot do */
static void test_fuzz(int chip)
{
    s_case = "fuzz";
    uint32_t hz = k_chips[chip].hz, q = k_chips[chip].quantum, us = hz / 1000000;
    for (int round = 0; round < 300; round++) {
        mf_mains_t m;
        mf_phasecut_t p;
        mf_phasecut_cfg_t pc = {rnd32() >> rnd32() % 32, rnd32() >> rnd32() % 32, rnd32() >> rnd32() % 32,
                                rnd32() >> rnd32() % 32, rnd32() >> rnd32() % 32};
        mf_mains_init(&m, hz, q, (int32_t)(rnd32() % 4001) - 2000);
        mf_phasecut_init(&p, &pc, hz);
        uint32_t start = rnd32(), len = hz / 100;
        bool clean = rnd32() & 1;
        for (int i = 0; i < 400; i++) {
            for (int k = (int)(rnd32() % 6); k > 0; k--) {
                uint32_t t = clean ? (uint32_t)i * (hz / 100) + (k & 1) * 1000 * us : start - rnd32() % (3 * len);
                mf_mains_edge(&m, rnd32() % 50 ? t : rnd32(), rnd32() % 20 ? k & 1 : rnd32() & 1);
            }
            if (rnd32() % 16 == 0) mf_phasecut_set(&p, rnd32() >> rnd32() % 32);
            mf_mains_cycle_t c = mf_mains_cycle(&m, start, len);
            CHECK(c.next_len % q == 0 && c.next_len / q <= 65535 && c.next_len >= 2000 * us, "length %u", c.next_len);
            mf_gate_t g = mf_phasecut_step(&p, c.next_len, c.fire_ok);
            CHECK(!g.on || (g.fire >= 100 * us && g.end == c.next_len - 800 * us && g.end - g.fire >= 200 * us),
                  "gate %u..%u of %u", g.fire, g.end, c.next_len);
            start += rnd32() % 40 ? len : rnd32();
            len = c.next_len;
            if (s_failures > 20) return;
        }
    }
}

/* ---- phase cut ---- */

static void test_conduction(void)
{
    s_case = "conduction";
    uint32_t last = 0;
    for (uint32_t p = 0; p <= 65535; p++) {
        uint32_t u = mf_phasecut_conduction(p);
        double back = power_of(u / 65535.0), want = p / 65535.0;
        CHECK(u >= last, "not monotonic at %u", p);
        CHECK(want < 0.01 || fabs(back - want) < 0.002 * want, "power %.5f gives %.5f", want, back);
        last = u;
        if (s_failures) return;
    }
    CHECK(mf_phasecut_conduction(0) == 0 && mf_phasecut_conduction(65535) == 65535, "ends");
    CHECK(abs((int)mf_phasecut_conduction(32768) - 32768) < 3, "half power is half the cycle");
}

#define HALF 800000u /* 10 ms at 80 MHz */
#define US   80u

static double conducts(mf_gate_t g)
{
    return g.on ? 1 - (double)g.fire / HALF : 0;
}

static void test_ramp(void)
{
    s_case = "ramp";
    mf_phasecut_t p;
    mf_phasecut_cfg_t c = {.min_power = 3277, .max_power = 65535, .ramp_ms = 400};
    const double bottom = mf_phasecut_conduction(3277) / 65535.0, step = 10.0 / 400;
    mf_phasecut_init(&p, &c, 80000000);
    CHECK(!mf_phasecut_step(&p, HALF, true).on, "starts off");

    mf_phasecut_set(&p, 32768);
    double u = conducts(mf_phasecut_step(&p, HALF, true));
    CHECK(fabs(u - bottom) < 1e-3, "turns on at %.3f, not at the bottom %.3f", u, bottom);
    double target = mf_phasecut_conduction(3277 + (65535 - 3277) / 2) / 65535.0;
    int n = 1;
    for (; n < 100; n++) {
        double v = conducts(mf_phasecut_step(&p, HALF, true));
        CHECK(v >= u && v - u <= step * 1.01, "jumps from %.3f to %.3f", u, v);
        if (v == u) break;
        u = v;
    }
    CHECK(fabs(u - target) < 1e-3 && abs(n - (int)ceil((target - bottom) / step) - 1) <= 1, "%.3f after %d cycles", u, n);

    mf_gate_t g = mf_phasecut_step(&p, HALF, true);
    for (int i = 0; i < 50; i++) CHECK(mf_phasecut_step(&p, HALF, true).fire == g.fire, "a steady lamp moves");
    CHECK(abs((int)(mf_phasecut_step(&p, HALF + 20, true).fire - g.fire)) <= 20, "follows the length one to one at most");

    mf_phasecut_set(&p, 65535); /* turn round in the middle of a ramp */
    for (int i = 0; i < 5; i++) u = conducts(mf_phasecut_step(&p, HALF, true));
    mf_phasecut_set(&p, 0);
    n = 0;
    for (;; n++) {
        g = mf_phasecut_step(&p, HALF, true);
        if (!g.on || n > 100) break;
        CHECK(u - conducts(g) <= step * 1.01 && conducts(g) <= u, "jumps from %.3f to %.3f", u, conducts(g));
        u = conducts(g);
    }
    CHECK(n < 100 && fabs(u - bottom) < 1e-3, "goes off at %.3f after %d cycles", u, n);

    mf_phasecut_set(&p, 65535);
    for (int i = 0; i < 100; i++) g = mf_phasecut_step(&p, HALF, true);
    CHECK(g.on && g.fire == MF_GATE_FIRE_MIN_US * US && g.end == HALF - MF_GATE_END_GUARD_US * US, "full brightness");
    CHECK(!mf_phasecut_step(&p, HALF, false).on, "fire_ok false is off at once");
    CHECK(fabs(conducts(mf_phasecut_step(&p, HALF, true)) - bottom) < 1e-3, "and starts from the bottom again");

    c.ramp_ms = 10000; /* slow ramps must not get lost in rounding */
    mf_phasecut_init(&p, &c, 80000000);
    mf_phasecut_set(&p, 65535);
    for (n = 0; n < 2000 && mf_phasecut_step(&p, HALF, true).fire > MF_GATE_FIRE_MIN_US * US; n++) {}
    CHECK(abs(n - (int)((1 - bottom) * 1000 - 10)) < 15, "10 s ramp took %d cycles", n);

    c = (mf_phasecut_cfg_t){.min_power = 0, .max_power = 65535, .ramp_ms = 400};
    mf_phasecut_init(&p, &c, 80000000);
    mf_phasecut_set(&p, 1);
    g = mf_phasecut_step(&p, HALF, true);
    CHECK(g.on && g.end - g.fire == MF_GATE_MIN_PULSE_US * US, "min 0 gives the shortest pulse");
}

static void test_boost(void)
{
    s_case = "boost";
    mf_phasecut_t p;
    mf_phasecut_cfg_t c = {.min_power = 3277, .max_power = 65535, .ramp_ms = 400, .boost_ms = 200, .boost_power = 19660};
    const double boost = mf_phasecut_conduction(19660) / 65535.0, bottom = mf_phasecut_conduction(3277) / 65535.0;
    mf_phasecut_init(&p, &c, 80000000);
    mf_phasecut_set(&p, 1);
    int held = 0;
    double u = 0;
    for (int i = 0; i < 60; i++) {
        u = conducts(mf_phasecut_step(&p, HALF, true));
        held += fabs(u - boost) < 1e-3;
    }
    CHECK(held >= 20 && held <= 22, "held for %d half cycles", held);
    CHECK(fabs(u - bottom) < 1e-3, "then %.3f", u);
    mf_phasecut_set(&p, 0);
    for (int i = 0; i < 60; i++) mf_phasecut_step(&p, HALF, true);
    mf_phasecut_set(&p, 1);
    mf_phasecut_step(&p, HALF, true);
    mf_phasecut_set(&p, 0); /* off during the boost: down at once */
    int n = 0;
    while (mf_phasecut_step(&p, HALF, true).on && n < 100) n++;
    CHECK(n < 12, "off after %d half cycles", n);
}

int main(void)
{
    printf("  %-30s %8s  %14s  %8s  %13s\n", "what the lamp sees (ESP32-C6)", "lock", "step rms, max", "moved", "visible rms, max");
    for (int chip = 0; chip < 2; chip++) {
        test_lock(chip);
        test_steady(chip);
        test_asymmetry(chip);
        test_edge_meets_gate(chip);
        test_early_gates(chip);
        test_faults(chip);
        test_masked(chip);
        test_mains_moves(chip);
        test_takeover(chip);
        test_takeover_at_window(chip);
        test_takeover_after_drift(chip);
        test_takeover_after_shift(chip);
        test_late_takeover(chip);
        test_combined_faults(chip);
        test_edge_order(chip);
        test_signal_loss(chip);
        test_fuzz(chip);
    }
    test_conduction();
    test_ramp();
    test_boost();
    printf("dimmer timing: %d checks, %d failures\n", s_checks, s_failures);
    return s_failures != 0;
}
