/* Bus table, Section 1 bus parsing, and the debounced event pump used by hw_irq_dispatch_task. */
#include <string.h>

#include "driver/gpio.h"
#include "driver/uart.h"
#include "esp_log.h"
#include "esp_timer.h"

#include "hal_priv.h"

static const char *TAG = "mf_hal";

mf_bus_t g_mf_buses[MF_HAL_MAX_BUSES];
SemaphoreHandle_t g_mf_bus_lock;

#define OUT_FIFO_LEN 8
static mf_hal_event_t s_out[OUT_FIFO_LEN];
static uint8_t s_out_head, s_out_count;

mf_bus_t *mf_hal_find(uint8_t bus_id, uint8_t kind)
{
    for (int i = 0; i < MF_HAL_MAX_BUSES; i++) {
        mf_bus_t *b = &g_mf_buses[i];
        if (b->used && b->id == bus_id) return b->kind == kind ? b : NULL;
    }
    return NULL;
}

esp_err_t mf_hal_init(void)
{
    if (g_mf_bus_lock) return ESP_OK;
    g_mf_bus_lock = xSemaphoreCreateMutex();
    hal_gpio_isr_queue_init();
    return g_mf_bus_lock ? ESP_OK : ESP_ERR_NO_MEM;
}

static void close_bus(mf_bus_t *b)
{
    switch (b->kind) {
    case MF_BUS_GPIO_IN:
    case MF_BUS_GPIO_OUT: hal_gpio_close(b); break;
    case MF_BUS_I2C: hal_i2c_close(b); break;
    case MF_BUS_PWM: hal_pwm_close(b); break;
    case MF_BUS_ADC: hal_adc_close(b); break;
    case MF_BUS_UART: hal_uart_close(b); break;
    case MF_BUS_RMT_TX:
    case MF_BUS_RMT_LED: hal_rmt_close(b); break;
    default: break;
    }
    memset(b, 0, sizeof(*b));
}

void mf_hal_reset(void)
{
    HAL_LOCK();
    for (int i = 0; i < MF_HAL_MAX_BUSES; i++) {
        if (g_mf_buses[i].used) close_bus(&g_mf_buses[i]);
    }
    s_out_count = 0;
    HAL_UNLOCK();
}

static esp_err_t open_bus(mf_bus_t *b, const uint8_t *cfg, uint8_t cfg_len)
{
    size_t want;
    void *dst;
    switch (b->kind) {
    case MF_BUS_GPIO_IN: dst = &b->u.in.cfg, want = sizeof(b->u.in.cfg); break;
    case MF_BUS_GPIO_OUT: dst = &b->u.out, want = sizeof(b->u.out); break;
    case MF_BUS_I2C: dst = &b->u.i2c.cfg, want = sizeof(b->u.i2c.cfg); break;
    case MF_BUS_PWM: dst = &b->u.pwm, want = sizeof(b->u.pwm); break;
    case MF_BUS_ADC: dst = &b->u.adc.cfg, want = sizeof(b->u.adc.cfg); break;
    case MF_BUS_UART: dst = &b->u.uart.cfg, want = sizeof(b->u.uart.cfg); break;
    case MF_BUS_RMT_TX: dst = &b->u.rmt.cfg, want = sizeof(b->u.rmt.cfg); break;
    case MF_BUS_RMT_LED: dst = &b->u.led.cfg, want = sizeof(b->u.led.cfg); break;
    default: return ESP_ERR_NOT_SUPPORTED;
    }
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
    default: return hal_rmt_led_open(b);
    }
}

int mf_hal_configure(const uint8_t *buses, size_t len, uint16_t bus_count)
{
    size_t off = 0;
    HAL_LOCK();
    for (uint16_t n = 0; n < bus_count; n++) {
        if (off + 3 > len || off + 3 + buses[off + 2] > len) {
            HAL_UNLOCK();
            ESP_LOGE(TAG, "bus table truncated at record %u", n);
            return -1;
        }
        uint8_t id = buses[off], kind = buses[off + 1], cfg_len = buses[off + 2];
        const uint8_t *cfg = buses + off + 3;
        off += 3 + cfg_len;

        mf_bus_t *slot = NULL;
        for (int i = 0; i < MF_HAL_MAX_BUSES && !slot; i++) {
            if (!g_mf_buses[i].used) slot = &g_mf_buses[i];
        }
        if (!slot) {
            ESP_LOGE(TAG, "more than %d buses", MF_HAL_MAX_BUSES);
            break;
        }
        memset(slot, 0, sizeof(*slot));
        slot->id = id;
        slot->kind = kind;
        esp_err_t err = open_bus(slot, cfg, cfg_len);
        if (err != ESP_OK) {
            ESP_LOGE(TAG, "bus %u (kind %u) failed: %s", id, kind, esp_err_to_name(err));
            memset(slot, 0, sizeof(*slot));
            continue;
        }
        slot->used = true;
        ESP_LOGI(TAG, "bus %u kind %u ready", id, kind);
    }
    HAL_UNLOCK();
    return (int)off;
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
