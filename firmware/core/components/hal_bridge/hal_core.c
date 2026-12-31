/* Bus table, Section 1 bus parsing, light outputs, and the debounced event pump used by hw_irq_dispatch_task. */
#include <string.h>

#include "driver/gpio.h"
#include "driver/uart.h"
#include "esp_log.h"
#include "esp_timer.h"

#include "hal_priv.h"

static const char *TAG = "mf_hal";

mf_bus_t g_mf_buses[MF_HAL_MAX_BUSES];
SemaphoreHandle_t g_mf_bus_lock;
static SemaphoreHandle_t s_light_lock; /* see "Locks" in hal_priv.h */

#define LIGHT_LOCK()   xSemaphoreTake(s_light_lock, portMAX_DELAY)
#define LIGHT_UNLOCK() xSemaphoreGive(s_light_lock)

#define OUT_FIFO_LEN 8
static mf_hal_event_t s_out[OUT_FIFO_LEN];
static uint8_t s_out_head, s_out_count;

mf_bus_t *mf_hal_find(uint8_t bus_id, uint8_t kind)
{
    for (int i = 0; i < MF_HAL_MAX_BUSES; i++) {
        mf_bus_t *b = &g_mf_buses[i];
        if (b->used && !b->parked && b->id == bus_id) return b->kind == kind ? b : NULL;
    }
    return NULL;
}

esp_err_t mf_hal_init(void)
{
    if (g_mf_bus_lock) return ESP_OK;
    g_mf_bus_lock = xSemaphoreCreateMutex();
    s_light_lock = xSemaphoreCreateMutex();
    hal_gpio_isr_queue_init();
    return g_mf_bus_lock && s_light_lock ? ESP_OK : ESP_ERR_NO_MEM;
}

/* Changes what the holders of s_light_lock see of a slot; on return none of them still uses its previous state */
static void publish(mf_bus_t *b, uint8_t id, bool used, bool parked)
{
    LIGHT_LOCK();
    b->id = id;
    b->used = used;
    b->parked = parked;
    LIGHT_UNLOCK();
}

static void close_bus(mf_bus_t *b)
{
    publish(b, b->id, false, false);
    switch (b->kind) {
    case MF_BUS_GPIO_IN:
    case MF_BUS_GPIO_OUT: hal_gpio_close(b); break;
    case MF_BUS_I2C: hal_i2c_close(b); break;
    case MF_BUS_PWM: hal_pwm_close(b); break;
    case MF_BUS_AC_DIMMER: hal_ac_dimmer_close(b); break;
    case MF_BUS_ADC: hal_adc_close(b); break;
    case MF_BUS_UART: hal_uart_close(b); break;
    case MF_BUS_RMT_TX:
    case MF_BUS_RMT_LED: hal_rmt_close(b); break;
    default: break;
    }
    memset(b, 0, sizeof(*b));
}

/* The endpoint that drives a light output, 0 = none */
static uint16_t link_ep(const mf_bus_t *b)
{
    if (b->kind == MF_BUS_PWM) return b->u.pwm.link_ep;
    return b->kind == MF_BUS_AC_DIMMER ? b->u.dim.cfg.link_ep : 0;
}

void mf_hal_reset(bool keep_lights)
{
    HAL_LOCK();
    for (int i = 0; i < MF_HAL_MAX_BUSES; i++) {
        mf_bus_t *b = &g_mf_buses[i];
        if (!b->used) continue;
        if (keep_lights && link_ep(b)) {
            publish(b, b->id, true, true);
        } else {
            close_bus(b);
        }
    }
    s_out_count = 0;
    HAL_UNLOCK();
}

/* The kind-specific config blob inside a bus slot; NULL for an unknown kind */
static void *bus_cfg(mf_bus_t *b, size_t *size)
{
    switch (b->kind) {
    case MF_BUS_GPIO_IN: *size = sizeof(b->u.in.cfg); return &b->u.in.cfg;
    case MF_BUS_GPIO_OUT: *size = sizeof(b->u.out); return &b->u.out;
    case MF_BUS_I2C: *size = sizeof(b->u.i2c.cfg); return &b->u.i2c.cfg;
    case MF_BUS_PWM: *size = sizeof(b->u.pwm); return &b->u.pwm;
    case MF_BUS_ADC: *size = sizeof(b->u.adc.cfg); return &b->u.adc.cfg;
    case MF_BUS_UART: *size = sizeof(b->u.uart.cfg); return &b->u.uart.cfg;
    case MF_BUS_RMT_TX: *size = sizeof(b->u.rmt.cfg); return &b->u.rmt.cfg;
    case MF_BUS_RMT_LED: *size = sizeof(b->u.led.cfg); return &b->u.led.cfg;
    case MF_BUS_AC_DIMMER: *size = sizeof(b->u.dim.cfg); return &b->u.dim.cfg;
    default: return NULL;
    }
}

static esp_err_t open_bus(mf_bus_t *b, const uint8_t *cfg, uint8_t cfg_len)
{
    size_t want;
    void *dst = bus_cfg(b, &want);
    if (!dst) return ESP_ERR_NOT_SUPPORTED;
    /* Zero-extend short blobs: appended fields default to 0 */
    memcpy(dst, cfg, cfg_len < want ? cfg_len : want);

    switch (b->kind) {
    case MF_BUS_GPIO_IN: return hal_gpio_in_open(b);
    case MF_BUS_GPIO_OUT: return hal_gpio_out_open(b);
    case MF_BUS_I2C: return hal_i2c_open(b);
    case MF_BUS_PWM: return hal_pwm_open(b);
    case MF_BUS_ADC: return hal_adc_open(b);
    case MF_BUS_UART: return hal_uart_open(b);
    case MF_BUS_RMT_TX: return hal_rmt_tx_open(b);
    case MF_BUS_AC_DIMMER: return hal_ac_dimmer_open(b);
    default: return hal_rmt_led_open(b);
    }
}

typedef struct {
    uint8_t id, kind, cfg_len;
    const uint8_t *cfg;
} bus_rec_t;

/* Reads the bus record at *off and advances *off past it; false when it does not fit in `len` */
static bool next_record(const uint8_t *buses, size_t len, size_t *off, bus_rec_t *r)
{
    const uint8_t *p = buses + *off;
    if (*off + 3 > len || *off + 3 + p[2] > len) return false;
    *r = (bus_rec_t){.id = p[0], .kind = p[1], .cfg_len = p[2], .cfg = p + 3};
    *off += 3 + p[2];
    return true;
}

/* True when the parked output `b` already runs exactly what the record asks for (short blobs are zero-extended) */
static bool parked_matches(mf_bus_t *b, const bus_rec_t *r)
{
    if (!b->used || !b->parked || b->kind != r->kind) return false;
    size_t size;
    const uint8_t *have = bus_cfg(b, &size);
    for (size_t i = 0; i < size; i++) {
        if (have[i] != (i < r->cfg_len ? r->cfg[i] : 0)) return false;
    }
    return true;
}

int mf_hal_configure(const uint8_t *buses, size_t len, uint16_t bus_count)
{
    uint16_t claims[MF_HAL_MAX_BUSES] = {0}; /* per slot: 1 + the record that adopts the parked output in it */
    bus_rec_t r;
    size_t off = 0;
    HAL_LOCK();

    /* Pass 1 only reads: a malformed table changes nothing, parked outputs stay parked */
    for (uint16_t n = 0; n < bus_count; n++) {
        if (!next_record(buses, len, &off, &r)) {
            HAL_UNLOCK();
            ESP_LOGE(TAG, "bus table truncated at record %u", n);
            return -1;
        }
        for (int i = 0; i < MF_HAL_MAX_BUSES; i++) {
            if (!claims[i] && parked_matches(&g_mf_buses[i], &r)) {
                claims[i] = n + 1;
                break;
            }
        }
    }
    for (int i = 0; i < MF_HAL_MAX_BUSES; i++) {
        if (g_mf_buses[i].used && g_mf_buses[i].parked && !claims[i]) close_bus(&g_mf_buses[i]);
    }

    /* Pass 2: adopt or open */
    off = 0;
    for (uint16_t n = 0; n < bus_count && next_record(buses, len, &off, &r); n++) {
        mf_bus_t *slot = NULL, *adopted = NULL;
        for (int i = 0; i < MF_HAL_MAX_BUSES; i++) {
            if (claims[i] == n + 1) adopted = &g_mf_buses[i];
            if (!slot && !g_mf_buses[i].used) slot = &g_mf_buses[i];
        }
        if (adopted) {
            publish(adopted, r.id, true, false);
            ESP_LOGI(TAG, "bus %u kind %u kept running", r.id, r.kind);
            continue;
        }
        if (!slot) {
            ESP_LOGE(TAG, "bus %u: more than %d buses", r.id, MF_HAL_MAX_BUSES);
            continue;
        }
        memset(slot, 0, sizeof(*slot));
        slot->id = r.id;
        slot->kind = r.kind;
        esp_err_t err = open_bus(slot, r.cfg, r.cfg_len);
        if (err != ESP_OK) {
            ESP_LOGE(TAG, "bus %u (kind %u) failed: %s", r.id, r.kind, esp_err_to_name(err));
            memset(slot, 0, sizeof(*slot));
            continue;
        }
        publish(slot, r.id, true, false);
        ESP_LOGI(TAG, "bus %u kind %u ready", r.id, r.kind);
    }
    HAL_UNLOCK();
    return (int)off;
}

/* ---- light outputs ---- */

static esp_err_t light_write(mf_bus_t *b, uint32_t brightness_q16)
{
    if (b->kind == MF_BUS_PWM) return hal_pwm_set_duty(b, brightness_q16);
    hal_ac_dimmer_set(b, brightness_q16);
    return ESP_OK;
}

static bool light_drives(const mf_bus_t *b, uint16_t local_ep)
{
    return local_ep && b->used && !b->parked && link_ep(b) == local_ep;
}

esp_err_t mf_hal_pwm_set(uint8_t bus_id, uint32_t duty_q16)
{
    LIGHT_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_PWM);
    if (!b) b = mf_hal_find(bus_id, MF_BUS_AC_DIMMER);
    esp_err_t err = b ? light_write(b, duty_q16) : ESP_ERR_NOT_FOUND;
    LIGHT_UNLOCK();
    return err;
}

esp_err_t mf_hal_light_set(uint16_t local_ep, uint32_t brightness_q16)
{
    esp_err_t err = ESP_ERR_NOT_FOUND;
    LIGHT_LOCK();
    for (int i = 0; i < MF_HAL_MAX_BUSES; i++) {
        if (!light_drives(&g_mf_buses[i], local_ep)) continue;
        esp_err_t e = light_write(&g_mf_buses[i], brightness_q16);
        if (e != ESP_OK || err == ESP_ERR_NOT_FOUND) err = e;
    }
    LIGHT_UNLOCK();
    return err;
}

bool mf_hal_light_linked(uint16_t local_ep)
{
    bool linked = false;
    LIGHT_LOCK();
    for (int i = 0; i < MF_HAL_MAX_BUSES && !linked; i++) linked = light_drives(&g_mf_buses[i], local_ep);
    LIGHT_UNLOCK();
    return linked;
}

/* ---- debounced event pump ---- */

static void push_out(uint8_t kind, uint8_t bus_id, int32_t value)
{
    if (s_out_count == OUT_FIFO_LEN) return;
    s_out[(s_out_head + s_out_count++) % OUT_FIFO_LEN] = (mf_hal_event_t){.kind = kind, .bus_id = bus_id, .value = value};
}

static bool pop_out(mf_hal_event_t *out)
{
    if (!s_out_count) return false;
    *out = s_out[s_out_head];
    s_out_head = (s_out_head + 1) % OUT_FIFO_LEN;
    s_out_count--;
    return true;
}

/* Runs debounce + UART idle-gap state machines; returns µs until the next deadline (-1 = none). */
static int64_t service(int64_t now)
{
    int64_t next = -1;
    for (int i = 0; i < MF_HAL_MAX_BUSES; i++) {
        mf_bus_t *b = &g_mf_buses[i];
        if (!b->used) continue;
        if (b->kind == MF_BUS_GPIO_IN && b->u.in.pending) {
            if (now >= b->u.in.deadline_us) {
                b->u.in.pending = false;
                uint8_t active = (uint8_t)(gpio_get_level(b->u.in.cfg.pin) ^ (b->u.in.cfg.active_low ? 1 : 0));
                if (active != b->u.in.stable) {
                    b->u.in.stable = active;
                    push_out(MF_HAL_EV_GPIO_CHANGE, b->id, active);
                    if (active) push_out(MF_HAL_EV_GPIO_CLICK, b->id, 1);
                }
            } else if (next < 0 || b->u.in.deadline_us - now < next) {
                next = b->u.in.deadline_us - now;
            }
        } else if (b->kind == MF_BUS_UART) {
            size_t len = 0;
            int64_t gap = (b->u.uart.cfg.frame_gap_ms ? b->u.uart.cfg.frame_gap_ms : 20) * 1000LL;
            uart_get_buffered_data_len(b->u.uart.cfg.port, &len);
            if (len != b->u.uart.last_len) {
                b->u.uart.last_len = len;
                b->u.uart.last_change_us = now;
                b->u.uart.reported = false;
            } else if (len && !b->u.uart.reported && now - b->u.uart.last_change_us >= gap) {
                b->u.uart.reported = true;
                push_out(MF_HAL_EV_UART_FRAME, b->id, (int32_t)len);
            }
            int64_t poll = gap / 2 > 10000 ? gap / 2 : 10000;
            if (next < 0 || poll < next) next = poll;
        }
    }
    hal_ac_dimmer_service(now);
    return next;
}

bool mf_hal_next_event(mf_hal_event_t *out, TickType_t wait)
{
    TickType_t start = xTaskGetTickCount();
    for (;;) {
        HAL_LOCK();
        bool got = pop_out(out);
        int64_t next_us = -1;
        if (!got) {
            next_us = service(esp_timer_get_time());
            got = pop_out(out);
        }
        HAL_UNLOCK();
        if (got) return true;

        TickType_t w = pdMS_TO_TICKS(100); /* re-scan periodically: buses can be (re)configured at any time */
        if (wait != portMAX_DELAY) {
            TickType_t elapsed = xTaskGetTickCount() - start;
            if (elapsed >= wait) return false;
            if (wait - elapsed < w) w = wait - elapsed;
        }
        if (next_us >= 0) {
            TickType_t t = pdMS_TO_TICKS((next_us + 999) / 1000);
            if (t == 0) t = 1;
            if (t < w) w = t;
        }
        mf_hw_event_t ev;
        if (!hal_gpio_irq_receive(&ev, w)) continue;
        HAL_LOCK();
        mf_bus_t *b = mf_hal_find(ev.bus_id, MF_BUS_GPIO_IN);
        if (b && b->u.in.cfg.pin == ev.pin) {
            uint16_t ms = b->u.in.cfg.debounce_ms ? b->u.in.cfg.debounce_ms : 30;
            b->u.in.pending = true;
            b->u.in.deadline_us = esp_timer_get_time() + ms * 1000LL;
        }
        HAL_UNLOCK();
    }
}

uint32_t mf_hal_dropped_irq_events(void)
{
    return hal_gpio_irq_dropped();
}
