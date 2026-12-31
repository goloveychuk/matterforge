/*
 * MCPWM driver of the leading-edge (TRIAC) AC dimmers. The timing maths is in mf_mains.c.
 *
 * One MCPWM timer counts one cycle per mains half cycle; each dimmer owns one operator whose compare A switches the
 * gate on and compare B switches it off. Period and compare values are shadow registers that latch at count 0, so the
 * CPU has a whole half cycle to write them and, when it is late or masked (radio, flash writes), the hardware repeats
 * the last cycle. No interrupt handler ever creates a gate edge, which is why none of them needs to be cache safe.
 *
 * The capture timer runs from the same group clock as the PWM timer, so both advance in a fixed integer ratio.
 *
 * Comparators and generators are driven through mcpwm_ll.h: mcpwm_new_generator() connects the pin before a force level
 * can be set, and mcpwm_del_generator() disables the pin's output. Here the generator is always forced off first and
 * the pad never stops being driven.
 *
 * Locking: open, close and service run with g_mf_bus_lock held. s_mux guards what tasks share with the interrupts. All
 * handlers share one interrupt source, hence one interrupt line, and never preempt each other.
 */
#include "hal_priv.h"
#include "soc/soc_caps.h"

#if SOC_MCPWM_SUPPORTED

#include <inttypes.h>
#include <string.h>

#include "driver/gpio.h"
#include "driver/gpio_filter.h"
#include "driver/mcpwm_prelude.h"
#include "esp_check.h"
#include "esp_heap_caps.h"
#include "esp_log.h"
#include "esp_rom_gpio.h"
#include "esp_rom_sys.h"
#include "esp_timer.h"
#include "hal/mcpwm_ll.h"
#include "soc/gpio_sig_map.h"
#include "soc/mcpwm_periph.h"

/* The IDF driver and capture_edges_enable() both read-modify-write int_ena; only one core makes that safe */
_Static_assert(SOC_CPU_CORES_NUM == 1, "the AC dimmer interrupts assume a single-core chip");

static const char *TAG = "mf_dimmer";

#define GROUP    0
#define HW       MCPWM_LL_GET_HW(GROUP)
#define COUNT_HZ 4000000 /* 0.25 us per count; a 16-bit period reaches 16 ms */
#define START_COUNTS (COUNT_HZ / 100) /* cycle length until the tracker steers it: a 50 Hz half cycle */

#define MAX_DIMMERS SOC_MCPWM_OPERATORS_PER_GROUP
_Static_assert(MAX_DIMMERS <= MF_MAINS_GATES, "the tracker has to know every gate");

/* Hardware indices. The IDF driver hands out the first free one and nothing else in this firmware uses MCPWM */
enum { TIMER = 0 };
enum { CAP_RISE = 0, CAP_FALL = 1, CAP_NOW = 2, CAP_COUNT = 3 };
enum { CMP_FIRE = 0, CMP_END = 1 };
enum { GEN = 0 };

#define EDGE_EVENTS (MCPWM_LL_EVENT_CAPTURE(CAP_RISE) | MCPWM_LL_EVENT_CAPTURE(CAP_FALL))
#define ZERO_EVENT  MCPWM_LL_EVENT_TIMER_EMPTY(TIMER)
#define NOW_EVENT   MCPWM_LL_EVENT_CAPTURE(CAP_NOW)

#define LATE_US             300 /* closer than this to the next count 0: too late to steer the next cycle */
#define WRITE_GUARD_US      100 /* the same limit re-checked right before the writes */
#define RELEASE_GUARD_US    20  /* distance from a gate pulse at which its force level may be released */
#define HELD_FIRE_US        500 /* earliest pulse of a forced gate: leaves the handler time to release it before */
#define ZC_FILTER_NS        780 /* at most 63 IO MUX clocks: 787 ns on ESP32-C6 (80 MHz) */

#define NO_LOCK_US     (3 * 1000000LL)
#define STATE_GAP_US   (10 * 1000000LL)
#define SUMMARY_US     (60 * 1000000LL)
#define SUMMARY_GAP_US (600 * 1000000LL)

typedef struct {
    bool active;       /* the count-0 interrupt drives this operator */
    bool held;         /* gate forced off */
    bool armed;        /* `gate` was written in an earlier cycle, so the hardware has latched it */
    uint8_t gate_pin;
    uint8_t off;       /* electrical level that keeps the TRIAC off */
    mf_gate_t gate;    /* last pulse written */
    mf_phasecut_t pc;
} dimmer_t;

typedef struct {
    mcpwm_timer_handle_t timer;
    mcpwm_cap_timer_handle_t cap_timer;
    mcpwm_cap_channel_handle_t cap[CAP_COUNT];
    mcpwm_oper_handle_t oper[MAX_DIMMERS];
    gpio_glitch_filter_handle_t filter;
    bool enabled;
    uint8_t zc_pin, zc_pull;
    int16_t zc_offset_us;
    uint32_t tick_hz;
    uint32_t ticks_per_us;
    uint32_t ratio; /* capture ticks per timer count */

    /* interrupt state */
    bool started;
    bool edges_masked;
    uint8_t edges;
    uint32_t start;    /* capture time of count 0 of the running cycle */
    uint32_t cur_len;  /* length of the running cycle in capture ticks */
    uint32_t next_len; /* length written last; the hardware takes it over at the next count 0 */
    mf_mains_t mains;
    dimmer_t dim[MAX_DIMMERS];

    /* log state, service() only */
    int64_t opened_us, locked_us, next_state_us, next_summary_us;
    uint32_t logged_missed, logged_losses;
    bool logged_locked, ever_locked, no_lock_logged, summary_logged;
} engine_t;

static portMUX_TYPE s_mux = portMUX_INITIALIZER_UNLOCKED;
static engine_t *s_eng; /* NULL while no dimmer is open */

/* ---- interrupts ---- */

static void capture_edges_enable(bool enable)
{
    if (enable) mcpwm_ll_intr_clear_status(HW, EDGE_EVENTS);
    mcpwm_ll_intr_enable(HW, EDGE_EVENTS, enable);
}

/* All handlers share one interrupt line. IDF enables an event before its handler, and disables a handler before its
 * event; an event in between would raise the line with nobody to clear it, and the CPU would never leave the dispatcher.
 * So the events are off whenever a handler is. */
static void events_enable(bool enable)
{
    portENTER_CRITICAL(&s_mux);
    if (!enable) mcpwm_ll_intr_enable(HW, EDGE_EVENTS | ZERO_EVENT, false);
    mcpwm_ll_intr_clear_status(HW, EDGE_EVENTS | ZERO_EVENT);
    if (enable) mcpwm_ll_intr_enable(HW, EDGE_EVENTS | ZERO_EVENT, true);
    portEXIT_CRITICAL(&s_mux);
}

/* Latches the capture timer and reads the PWM timer count right behind it. Call with interrupts masked. The raw
 * interrupt bit (its interrupt stays disabled) tells when the hardware has latched the value, so it is never stale.
 * The count register holds the count that comes next (see mcpwm_ll_timer_get_count_value(), which cannot be used here:
 * it wraps with the period register, which may already hold the next period). In the last count of a cycle this
 * returns 0, as if the next cycle had just begun: one count early. */
static bool capture_now(uint32_t *now, uint32_t *count)
{
    mcpwm_ll_intr_clear_status(HW, NOW_EVENT);
    mcpwm_ll_trigger_soft_capture(HW, CAP_NOW);
    uint32_t next = HW->timer[TIMER].timer_status.val & 0xffff;
    *count = next ? next - 1 : 0;
    for (int i = 0; i < 50; i++) {
        if (HW->int_raw.val & NOW_EVENT) {
            *now = mcpwm_ll_capture_get_value(HW, CAP_NOW);
            return true;
        }
    }
    return false;
}

static bool on_edge(mcpwm_cap_channel_handle_t ch, const mcpwm_capture_event_data_t *ev, void *arg)
{
    engine_t *e = arg;
    if (e->edges >= MF_EDGES_PER_CYCLE_MAX) {
        capture_edges_enable(false);
        e->edges_masked = true;
        return false;
    }
    e->edges++;
    mf_mains_edge(&e->mains, ev->cap_value, ch == e->cap[CAP_RISE]);
    return false;
}

static void hold_gate(int op, dimmer_t *d)
{
    mcpwm_ll_gen_set_continue_force_level(HW, op, GEN, d->off); /* takes effect at once */
    d->held = true;
    d->armed = false;
}

/* Writes one gate pulse for the next cycle, or forces the gate off. period: timer counts of the next cycle. */
static void write_gate(const engine_t *e, int op, dimmer_t *d, const mf_gate_t *g, uint32_t period)
{
    uint32_t fire = g->fire / e->ratio, end = g->end / e->ratio, held_fire = HELD_FIRE_US * (COUNT_HZ / 1000000);
    if (d->held && fire < held_fire) fire = held_fire;
    if (!g->on || fire == 0 || fire >= end || end >= period) {
        hold_gate(op, d);
        return;
    }
    mcpwm_ll_operator_set_compare_value(HW, op, CMP_FIRE, fire);
    mcpwm_ll_operator_set_compare_value(HW, op, CMP_END, end);
    d->gate = (mf_gate_t){.on = true, .fire = fire * e->ratio, .end = end * e->ratio};
    d->armed = true;
}

/* Count 0: a new half cycle has started. Steers the next one. */
static bool on_count_zero(mcpwm_timer_handle_t timer, const mcpwm_timer_event_data_t *ev, void *arg)
{
    engine_t *e = arg;
    uint32_t now, count;
    portENTER_CRITICAL_ISR(&s_mux);
    bool ok = capture_now(&now, &count);
    portEXIT_CRITICAL_ISR(&s_mux);

    e->edges = 0;
    if (e->edges_masked) {
        e->edges_masked = false;
        capture_edges_enable(true);
    }
    if (!ok) return false;

    /* A handler that starts later than one cycle finds the next count 0 pending as well and runs twice in one cycle */
    uint32_t start = now - count * e->ratio;
    if (e->started && start - e->start + e->cur_len / 2 < e->cur_len) return false;
    e->started = true;
    e->start = start;
    e->cur_len = e->next_len; /* writes never straddle a count 0, so whatever was written has latched by now */
    if (now - start + LATE_US * e->ticks_per_us > e->cur_len) return false;

    mf_mains_cycle_t c = mf_mains_cycle(&e->mains, start, e->cur_len);
    mf_gate_t gate[MAX_DIMMERS] = {0};
    for (int i = 0; i < MAX_DIMMERS; i++) {
        if (e->dim[i].active) gate[i] = mf_phasecut_step(&e->dim[i].pc, c.next_len, c.fire_ok);
    }

    portENTER_CRITICAL_ISR(&s_mux);
    if (capture_now(&now, &count) && now - start + WRITE_GUARD_US * e->ticks_per_us < e->cur_len) {
        uint32_t elapsed = now - start, guard = RELEASE_GUARD_US * e->ticks_per_us;
        uint32_t period = c.next_len / e->ratio;
        if (mcpwm_timer_set_period(timer, period) == ESP_OK) {
            e->next_len = period * e->ratio;
        } else {
            period = 0; /* out of the 16-bit range: every gate stays off */
        }
        for (int i = 0; i < MAX_DIMMERS; i++) {
            dimmer_t *d = &e->dim[i];
            if (!d->active) continue;
            /* d->gate is the running cycle's pulse. The generator went off at count 0 and stays off outside the pulse,
             * so releasing the force there cannot change the pin, whatever the generator did while it was forced. */
            if (d->held && d->armed && gate[i].on &&
                (elapsed + guard < d->gate.fire || elapsed > d->gate.end + guard)) {
                mcpwm_ll_gen_disable_continue_force_action(HW, i, GEN);
                d->held = false;
            }
            write_gate(e, i, d, &gate[i], period);
            mf_mains_gate(&e->mains, i, d->armed, d->gate.fire);
        }
    }
    portEXIT_CRITICAL_ISR(&s_mux);
    return false;
}

/* ---- pins ---- */

/* Drives the gate to its off level as a plain GPIO output. Connecting SIG_GPIO_OUT_IDX first replaces the PWM signal in
 * one register write and clears an output inversion left by an earlier user of the pin, which gpio_config() keeps. */
static esp_err_t gate_pin_off(uint8_t pin, int off)
{
    gpio_set_level(pin, off);
    esp_rom_gpio_connect_out_signal(pin, SIG_GPIO_OUT_IDX, false, false);
    gpio_config_t io = {
        .pin_bit_mask = 1ULL << pin,
        .mode = GPIO_MODE_OUTPUT,
        .intr_type = GPIO_INTR_DISABLE,
    };
    return gpio_config(&io);
}

static esp_err_t zc_pin_open(engine_t *e)
{
    gpio_config_t io = {
        .pin_bit_mask = 1ULL << e->zc_pin,
        .mode = GPIO_MODE_INPUT,
        .pull_up_en = e->zc_pull == MF_PULL_UP ? GPIO_PULLUP_ENABLE : GPIO_PULLUP_DISABLE,
        .pull_down_en = e->zc_pull == MF_PULL_DOWN ? GPIO_PULLDOWN_ENABLE : GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_DISABLE,
#if SOC_GPIO_SUPPORT_PIN_HYS_FILTER
        .hys_ctrl_mode = GPIO_HYS_SOFT_ENABLE, /* ESP32-H2; the ESP32-C6 pads have no switchable hysteresis */
#endif
    };
    ESP_RETURN_ON_ERROR(gpio_config(&io), TAG, "zero-cross pin");

    /* The filter sits before the GPIO matrix, so the capture channels see the filtered signal */
    gpio_flex_glitch_filter_config_t f = {
        .clk_src = GLITCH_FILTER_CLK_SRC_DEFAULT,
        .gpio_num = e->zc_pin,
        .window_width_ns = ZC_FILTER_NS,
        .window_thres_ns = ZC_FILTER_NS,
    };
    esp_err_t err = gpio_new_flex_glitch_filter(&f, &e->filter);
    if (err == ESP_OK) err = gpio_glitch_filter_enable(e->filter);
    if (err != ESP_OK) ESP_LOGW(TAG, "no glitch filter on the zero-cross pin: %s", esp_err_to_name(err));
    return ESP_OK;
}

/* ---- engine: what all dimmers share ---- */

static void engine_close(engine_t *e)
{
    if (e->enabled) {
        events_enable(false);
        mcpwm_timer_start_stop(e->timer, MCPWM_TIMER_STOP_EMPTY);
        mcpwm_timer_disable(e->timer);
        for (int i = 0; i < CAP_COUNT; i++) mcpwm_capture_channel_disable(e->cap[i]);
        mcpwm_capture_timer_stop(e->cap_timer);
        mcpwm_capture_timer_disable(e->cap_timer);
    }
    for (int i = 0; i < CAP_COUNT; i++) {
        if (e->cap[i]) mcpwm_del_capture_channel(e->cap[i]);
    }
    if (e->cap_timer) mcpwm_del_capture_timer(e->cap_timer);
    for (int i = 0; i < MAX_DIMMERS; i++) {
        if (e->oper[i]) mcpwm_del_operator(e->oper[i]);
    }
    if (e->timer) mcpwm_del_timer(e->timer);
    if (e->filter) {
        gpio_glitch_filter_disable(e->filter);
        gpio_del_glitch_filter(e->filter);
    }
    gpio_reset_pin(e->zc_pin);
    heap_caps_free(e);
}

/* Checks on the chip what the interrupts rely on: a software capture is readable at once and runs at tick_hz */
static esp_err_t check_capture(const engine_t *e)
{
    uint32_t t0 = 0, t1 = 0, count;
    portENTER_CRITICAL(&s_mux);
    bool ok = capture_now(&t0, &count);
    esp_rom_delay_us(50);
    ok = capture_now(&t1, &count) && ok;
    portEXIT_CRITICAL(&s_mux);
    uint32_t us = (t1 - t0) / e->ticks_per_us;
    if (ok && us >= 45 && us <= 100) return ESP_OK;
    ESP_LOGE(TAG, "software capture failed its self test (ok=%d, 50 us measured as %" PRIu32 " us)", ok, us);
    return ESP_ERR_INVALID_RESPONSE;
}

static esp_err_t engine_start(engine_t *e)
{
    ESP_RETURN_ON_ERROR(zc_pin_open(e), TAG, "zero-cross pin");

    /* Creating the PWM timer first settles the group clock: mcpwm_set_prescale() keeps the default group divider of 2
     * (80 MHz on ESP32-C6, 48 MHz on ESP32-H2) and the capture timer then has to accept it. */
    mcpwm_timer_config_t tc = {
        .group_id = GROUP,
        .clk_src = MCPWM_TIMER_CLK_SRC_DEFAULT,
        .resolution_hz = COUNT_HZ,
        .count_mode = MCPWM_TIMER_COUNT_MODE_UP,
        .period_ticks = START_COUNTS,
        .flags.update_period_on_empty = true,
    };
    ESP_RETURN_ON_ERROR(mcpwm_new_timer(&tc, &e->timer), TAG, "timer");
    mcpwm_capture_timer_config_t ctc = {.group_id = GROUP, .clk_src = MCPWM_CAPTURE_CLK_SRC_DEFAULT};
    ESP_RETURN_ON_ERROR(mcpwm_new_capture_timer(&ctc, &e->cap_timer), TAG, "capture timer");
    ESP_RETURN_ON_ERROR(mcpwm_capture_timer_get_resolution(e->cap_timer, &e->tick_hz), TAG, "resolution");
    if (e->tick_hz % COUNT_HZ || e->tick_hz % 1000000) {
        ESP_LOGE(TAG, "capture clock %" PRIu32 " Hz is no multiple of the %d Hz timer clock", e->tick_hz, COUNT_HZ);
        return ESP_ERR_NOT_SUPPORTED;
    }
    e->ratio = e->tick_hz / COUNT_HZ;
    e->ticks_per_us = e->tick_hz / 1000000;
    e->cur_len = e->next_len = START_COUNTS * e->ratio;
    mf_mains_init(&e->mains, e->tick_hz, e->ratio, e->zc_offset_us);

    for (int i = 0; i < CAP_COUNT; i++) {
        mcpwm_capture_channel_config_t cc = {
            .gpio_num = i == CAP_NOW ? -1 : e->zc_pin,
            .prescale = 1,
            .flags.pos_edge = i == CAP_RISE,
            .flags.neg_edge = i == CAP_FALL,
            .flags.pull_up = e->zc_pull == MF_PULL_UP,
            .flags.pull_down = e->zc_pull == MF_PULL_DOWN,
        };
        ESP_RETURN_ON_ERROR(mcpwm_new_capture_channel(e->cap_timer, &cc, &e->cap[i]), TAG, "capture channel");
        if (i == CAP_NOW) continue;
        mcpwm_capture_event_callbacks_t cb = {.on_cap = on_edge};
        ESP_RETURN_ON_ERROR(mcpwm_capture_channel_register_event_callbacks(e->cap[i], &cb, e), TAG, "capture isr");
    }
    for (int i = 0; i < MAX_DIMMERS; i++) {
        mcpwm_operator_config_t oc = {.group_id = GROUP};
        ESP_RETURN_ON_ERROR(mcpwm_new_operator(&oc, &e->oper[i]), TAG, "operator");
        ESP_RETURN_ON_ERROR(mcpwm_operator_connect_timer(e->oper[i], e->timer), TAG, "operator");
    }
    mcpwm_timer_event_callbacks_t tcb = {.on_empty = on_count_zero};
    ESP_RETURN_ON_ERROR(mcpwm_timer_register_event_callbacks(e->timer, &tcb, e), TAG, "timer isr");

    e->enabled = true;
    events_enable(false);
    ESP_RETURN_ON_ERROR(mcpwm_capture_timer_enable(e->cap_timer), TAG, "enable");
    ESP_RETURN_ON_ERROR(mcpwm_capture_timer_start(e->cap_timer), TAG, "enable");
    for (int i = 0; i < CAP_COUNT; i++) {
        ESP_RETURN_ON_ERROR(mcpwm_capture_channel_enable(e->cap[i]), TAG, "enable");
    }
    ESP_RETURN_ON_ERROR(check_capture(e), TAG, "capture");
    ESP_RETURN_ON_ERROR(mcpwm_timer_enable(e->timer), TAG, "enable");
    events_enable(true);
    return mcpwm_timer_start_stop(e->timer, MCPWM_TIMER_START_NO_STOP);
}

static esp_err_t engine_open(const mf_cfg_ac_dimmer_t *c)
{
    engine_t *e = heap_caps_calloc(1, sizeof(*e), MALLOC_CAP_INTERNAL | MALLOC_CAP_8BIT);
    if (!e) return ESP_ERR_NO_MEM;
    e->zc_pin = c->zc_pin;
    e->zc_pull = c->zc_pull;
    e->zc_offset_us = c->zc_offset_us;
    e->opened_us = esp_timer_get_time();
    esp_err_t err = engine_start(e);
    if (err != ESP_OK) {
        engine_close(e);
        return err;
    }
    portENTER_CRITICAL(&s_mux);
    s_eng = e;
    portEXIT_CRITICAL(&s_mux);
    return ESP_OK;
}

/* ---- one dimmer ---- */

esp_err_t hal_ac_dimmer_open(mf_bus_t *b)
{
    const mf_cfg_ac_dimmer_t *c = &b->u.dim.cfg;
    int off = c->inverted ? 1 : 0;
    if (!GPIO_IS_VALID_OUTPUT_GPIO(c->gate_pin) || !GPIO_IS_VALID_GPIO(c->zc_pin) || c->gate_pin == c->zc_pin) {
        ESP_LOGE(TAG, "bus %u: invalid pins (gate %u, zero-cross %u)", b->id, c->gate_pin, c->zc_pin);
        return ESP_ERR_INVALID_ARG;
    }
    int slot = -1;
    for (int i = MAX_DIMMERS - 1; i >= 0; i--) {
        if (!s_eng || !s_eng->dim[i].active) {
            slot = i;
        } else if (s_eng->dim[i].gate_pin == c->gate_pin) {
            ESP_LOGE(TAG, "bus %u: gate pin %u already belongs to another dimmer", b->id, c->gate_pin);
            return ESP_ERR_INVALID_ARG;
        }
    }

    /* From here on the pin is driven, and every failure below leaves it at the off level */
    esp_err_t err = gate_pin_off(c->gate_pin, off);
    if (err != ESP_OK) return err;
    if (slot < 0) {
        ESP_LOGE(TAG, "bus %u: at most %d AC dimmers", b->id, MAX_DIMMERS);
        return ESP_ERR_NOT_FOUND;
    }
    if (c->max_power && c->max_power < c->min_power) {
        ESP_LOGE(TAG, "bus %u: max_power is below min_power", b->id);
        return ESP_ERR_INVALID_ARG;
    }
    if (!s_eng) {
        err = engine_open(c);
        if (err != ESP_OK) return err;
    } else if (s_eng->zc_pin != c->zc_pin || s_eng->zc_pull != c->zc_pull || s_eng->zc_offset_us != c->zc_offset_us) {
        ESP_LOGE(TAG, "bus %u: all AC dimmers must use the same zero-cross pin, pull and offset (GPIO %u)", b->id,
                 s_eng->zc_pin);
        return ESP_ERR_INVALID_ARG;
    }

    dimmer_t *d = &s_eng->dim[slot];
    memset(d, 0, sizeof(*d));
    d->gate_pin = c->gate_pin;
    d->off = off;
    mf_phasecut_cfg_t pc = {
        .min_power = c->min_power,
        .max_power = c->max_power ? c->max_power : 65535,
        .ramp_ms = c->ramp_ms ? c->ramp_ms : 400,
        .boost_ms = c->boost_ms,
        .boost_power = c->boost_power ? c->boost_power : 65535 * 30 / 100,
    };
    mf_phasecut_init(&d->pc, &pc, s_eng->tick_hz);

    /* The interrupt does not touch an inactive operator. Off level first, the pin last. */
    hold_gate(slot, d);
    mcpwm_generator_action_t on_act = off ? MCPWM_GEN_ACTION_LOW : MCPWM_GEN_ACTION_HIGH;
    mcpwm_generator_action_t off_act = off ? MCPWM_GEN_ACTION_HIGH : MCPWM_GEN_ACTION_LOW;
    mcpwm_ll_generator_reset_actions(HW, slot, GEN);
    mcpwm_ll_generator_set_action_on_timer_event(HW, slot, GEN, MCPWM_TIMER_DIRECTION_UP, MCPWM_TIMER_EVENT_EMPTY,
                                                 off_act);
    mcpwm_ll_generator_set_action_on_compare_event(HW, slot, GEN, MCPWM_TIMER_DIRECTION_UP, CMP_FIRE, on_act);
    mcpwm_ll_generator_set_action_on_compare_event(HW, slot, GEN, MCPWM_TIMER_DIRECTION_UP, CMP_END, off_act);
    mcpwm_ll_operator_enable_update_compare_on_tez(HW, slot, CMP_FIRE, true);
    mcpwm_ll_operator_enable_update_compare_on_tez(HW, slot, CMP_END, true);
    esp_rom_gpio_connect_out_signal(c->gate_pin, mcpwm_periph_signals.groups[GROUP].operators[slot].generators[GEN].pwm_sig,
                                    false, false);

    portENTER_CRITICAL(&s_mux);
    d->active = true;
    portEXIT_CRITICAL(&s_mux);
    b->u.dim.slot = slot;
    return ESP_OK;
}

void hal_ac_dimmer_close(mf_bus_t *b)
{
    engine_t *e = s_eng;
    dimmer_t *d = &e->dim[b->u.dim.slot];
    portENTER_CRITICAL(&s_mux);
    d->active = false;
    hold_gate(b->u.dim.slot, d);
    portEXIT_CRITICAL(&s_mux);
    gate_pin_off(d->gate_pin, d->off);

    for (int i = 0; i < MAX_DIMMERS; i++) {
        if (e->dim[i].active) return;
    }
    portENTER_CRITICAL(&s_mux);
    s_eng = NULL;
    portEXIT_CRITICAL(&s_mux);
    engine_close(e);
}

void hal_ac_dimmer_set(mf_bus_t *b, uint32_t brightness_q16)
{
    mf_phasecut_set(&s_eng->dim[b->u.dim.slot].pc, brightness_q16 > 65535 ? 65535 : brightness_q16);
}

/* ---- diagnostics ---- */

bool mf_hal_mains_stats(mf_mains_stats_t *out)
{
    portENTER_CRITICAL(&s_mux);
    bool open = s_eng != NULL;
    if (open) *out = s_eng->mains.stats;
    portEXIT_CRITICAL(&s_mux);
    return open;
}

void hal_ac_dimmer_service(int64_t now)
{
    mf_mains_stats_t s;
    if (!mf_hal_mains_stats(&s)) return;
    engine_t *e = s_eng;

    if (s.locked != e->logged_locked && now >= e->next_state_us) {
        e->logged_locked = s.locked;
        e->next_state_us = now + STATE_GAP_US;
        if (s.locked) {
            e->ever_locked = true;
            e->locked_us = now;
            ESP_LOGW(TAG, "mains locked: %" PRIu32 ".%03" PRIu32 " Hz, %s zero-cross signal, pulse %" PRIu32 " us",
                     s.mains_mhz / 1000, s.mains_mhz % 1000, s.shape == MF_ZC_SQUARE ? "square" : "pulse", s.pulse_us);
        } else {
            ESP_LOGW(TAG, "mains lock lost (%" PRIu32 " times), outputs off: edges=%" PRIu32 " rejected=%" PRIu32
                     " missed=%" PRIu32, s.lock_losses, s.edges, s.rejected, s.missed);
        }
    }
    if (!s.locked && !e->ever_locked && !e->no_lock_logged && now - e->opened_us >= NO_LOCK_US) {
        e->no_lock_logged = true;
        if (s.edges) {
            ESP_LOGW(TAG, "zero-cross signal on GPIO %u is not usable: edges=%" PRIu32 " rejected=%" PRIu32, e->zc_pin,
                     s.edges, s.rejected);
        } else {
            ESP_LOGW(TAG, "no zero-cross signal on GPIO %u", e->zc_pin);
        }
    }
    if (s.locked && e->logged_locked && now - e->locked_us >= SUMMARY_US && now >= e->next_summary_us &&
        (!e->summary_logged || s.missed != e->logged_missed || s.lock_losses != e->logged_losses)) {
        e->summary_logged = true;
        e->next_summary_us = now + SUMMARY_GAP_US;
        e->logged_missed = s.missed;
        e->logged_losses = s.lock_losses;
        ESP_LOGW(TAG, "mains %" PRIu32 ".%03" PRIu32 " Hz: jitter_ns=%" PRIu32 " step_ns=%" PRIu32 " rejected=%" PRIu32
                 " missed=%" PRIu32 " lock_losses=%" PRIu32, s.mains_mhz / 1000, s.mains_mhz % 1000, s.jitter_ns,
                 s.step_ns, s.rejected, s.missed, s.lock_losses);
    }
}

#else /* !SOC_MCPWM_SUPPORTED */

esp_err_t hal_ac_dimmer_open(mf_bus_t *b)
{
    return ESP_ERR_NOT_SUPPORTED;
}

void hal_ac_dimmer_close(mf_bus_t *b) {}

void hal_ac_dimmer_set(mf_bus_t *b, uint32_t brightness_q16) {}

bool mf_hal_mains_stats(mf_mains_stats_t *out)
{
    return false;
}

void hal_ac_dimmer_service(int64_t now) {}

#endif
