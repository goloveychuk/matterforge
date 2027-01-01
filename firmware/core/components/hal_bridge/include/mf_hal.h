/*
 * MatterForge v1 Core HAL: 8 primitives (gpio, i2c, pwm, adc, uart, rmt, ac dimmer, kv) behind a bus_id indirection.
 *
 * Buses come from Section 1 of the logic bundle: `u8 bus_id, u8 kind, u8 cfg_len, u8 cfg[cfg_len]` where cfg is
 * one of the little-endian packed structs below. Shorter cfg blobs are zero-extended, so fields can only ever be
 * appended (a zero field always means "default").
 *
 * Interrupt path: GPIO ISRs live in IRAM, touch only DRAM data and inline register accessors, and push one
 * 16-byte mf_hw_event_t into a statically allocated internal-DRAM FreeRTOS queue. Debouncing, click detection and
 * UART frame (idle-gap) detection happen in task context inside mf_hal_next_event().
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "esp_err.h"
#include "freertos/FreeRTOS.h"

#include "mf_mains.h"

#ifdef __cplusplus
extern "C" {
#endif

#define MF_HAL_MAX_BUSES 16

/* ---- Section 1 kind-specific config blobs (little-endian, packed) ---- */

enum { MF_PULL_NONE = 0, MF_PULL_UP = 1, MF_PULL_DOWN = 2 };

typedef struct __attribute__((packed)) {
    uint8_t pin;
    uint8_t pull;        /* MF_PULL_* */
    uint8_t active_low;  /* 1: pressed == low level */
    uint8_t reserved;
    uint16_t debounce_ms; /* 0 -> 30 ms */
} mf_cfg_gpio_in_t;

typedef struct __attribute__((packed)) {
    uint8_t pin;
    uint8_t initial_level;
    uint8_t open_drain;
    uint8_t inverted;
} mf_cfg_gpio_out_t;

typedef struct __attribute__((packed)) {
    uint8_t sda;
    uint8_t scl;
    uint8_t port;              /* 0xFF / 0 -> auto */
    uint8_t internal_pullup;
    uint32_t freq_hz;          /* 0 -> 100 kHz */
    uint16_t clock_stretch_ms; /* SCL low (clock-stretch) timeout, 0 -> 50 ms */
    uint16_t timeout_ms;       /* whole-transaction timeout, 0 -> 100 ms */
} mf_cfg_i2c_t;

typedef struct __attribute__((packed)) {
    uint8_t pin;
    uint8_t channel;  /* LEDC channel 0..5 */
    uint8_t timer;    /* LEDC timer 0..3 */
    uint8_t resolution_bits; /* 0 -> 13 */
    uint32_t freq_hz; /* 0 -> 1 kHz */
    uint8_t inverted;
    uint16_t link_ep; /* local endpoint id whose OnOff + CurrentLevel drive this output, 0 = none */
} mf_cfg_pwm_t;

/* Leading-edge (TRIAC) AC dimmer on MCPWM. All dimmers share one zero-cross pin (one mains phase, one MCPWM timer);
 * each needs its own gate pin (at most 3). Power is the fraction of full power of a resistive load, Q16. */
typedef struct __attribute__((packed)) {
    uint8_t gate_pin;
    uint8_t zc_pin;
    uint8_t zc_pull;       /* MF_PULL_* */
    uint8_t inverted;      /* 1: gate driver is active low */
    uint16_t link_ep;      /* local endpoint id whose OnOff + CurrentLevel drive this output, 0 = none */
    uint16_t min_power;    /* power at the lowest brightness, 0 -> the lowest the gate timing allows */
    uint16_t max_power;    /* power at full brightness, 0 -> 65535 */
    uint16_t ramp_ms;      /* time of a full 0..100 % conduction sweep, 0 -> 400 ms */
    int16_t zc_offset_us;  /* added to the detected zero crossing (positive = the real zero is later) */
    uint16_t boost_ms;     /* start boost for bulbs that do not start at min_power, 0 = none */
    uint16_t boost_power;  /* power during the start boost, 0 -> 30 % */
} mf_cfg_ac_dimmer_t;

_Static_assert(sizeof(mf_cfg_pwm_t) == 11, "mf_cfg_pwm_t layout");
_Static_assert(sizeof(mf_cfg_ac_dimmer_t) == 18, "mf_cfg_ac_dimmer_t layout");

typedef struct __attribute__((packed)) {
    uint8_t pin;
    uint8_t atten; /* 0 -> 12 dB (default), 1 = 0 dB, 2 = 2.5 dB, 3 = 6 dB, 4 = 12 dB */
} mf_cfg_adc_t;

typedef struct __attribute__((packed)) {
    uint8_t port;      /* UART_NUM_1 by default (0 is the console) */
    uint8_t tx;
    uint8_t rx;
    uint8_t de_re;     /* RS-485 driver-enable/receiver-enable pin (RTS), 0xFF = plain UART */
    uint32_t baud;     /* 0 -> 115200 */
    uint8_t data_bits; /* 5..8, 0 -> 8 */
    uint8_t parity;    /* 0 none, 1 odd, 2 even */
    uint8_t stop_bits; /* 1 or 2, 0 -> 1 */
    uint8_t frame_gap_ms; /* RX idle time that closes a frame, 0 -> 20 ms */
    uint16_t rx_buf;   /* ring buffer bytes, 0 -> 512 */
} mf_cfg_uart_t;

typedef struct __attribute__((packed)) {
    uint8_t pin;
    uint8_t reserved[3];
    uint32_t carrier_hz; /* default carrier for rmtTxPulses when the call passes 0 (0 = none) */
    uint8_t carrier_duty_pct; /* 0 -> 33 */
} mf_cfg_rmt_tx_t;

typedef struct __attribute__((packed)) {
    uint8_t pin;
    uint8_t order;      /* 0 GRB (WS2812), 1 RGB */
    uint16_t led_count; /* informational upper bound */
} mf_cfg_rmt_led_t;

/* ---- Interrupt events (exactly 16 bytes, produced by IRAM ISRs) ---- */

typedef enum {
    MF_HW_EV_GPIO_EDGE = 1,
} mf_hw_event_type_t;

typedef struct {
    uint8_t type;   /* mf_hw_event_type_t */
    uint8_t bus_id;
    uint8_t level;
    uint8_t pin;
    uint32_t tick;  /* xTaskGetTickCountFromISR() */
    uint32_t seq;   /* per-queue sequence number (gap = dropped events) */
    uint32_t reserved;
} mf_hw_event_t;

_Static_assert(sizeof(mf_hw_event_t) == 16, "mf_hw_event_t must be 16 bytes");

/* ---- Debounced events delivered to hw_irq_dispatch_task ---- */

typedef enum {
    MF_HAL_EV_GPIO_CHANGE = 1, /* value = new logical level (1 = active) */
    MF_HAL_EV_GPIO_CLICK  = 2, /* value = 1 on each press */
    MF_HAL_EV_UART_FRAME  = 3, /* value = bytes buffered */
} mf_hal_event_kind_t;

typedef struct {
    uint8_t kind;
    uint8_t bus_id;
    int32_t value;
} mf_hal_event_t;

/* ---- Lifecycle ---- */

esp_err_t mf_hal_init(void);
/* Releases every configured bus. With keep_lights (another bundle takes over) the PWM and AC dimmer outputs linked to an endpoint
 * are parked instead (one that only JS drives is closed: nothing would turn it off any more). Parked outputs keep driving their last brightness until the next mf_hal_configure() adopts the ones whose kind and
 * config are byte-identical (under any bus id) and closes the others, so an unchanged lamp never blinks. A later
 * mf_hal_reset(false) closes parked outputs too. */
void mf_hal_reset(bool keep_lights);
/* Parses `bus_count` bus records from Section 1 starting at `buses` (bounded by `len`) and configures them. Parked
 * outputs that are not adopted are closed before anything is opened (they may hold a pin or channel a new bus uses).
 * Returns the number of bytes consumed or -1 on malformed input, which changes nothing (parked outputs stay parked). A
 * bus that cannot be opened is logged and left out; the others work. */
int mf_hal_configure(const uint8_t *buses, size_t len, uint16_t bus_count);
/* Blocks up to `wait` ticks for the next debounced event; returns true when *out was filled. */
bool mf_hal_next_event(mf_hal_event_t *out, TickType_t wait);
uint32_t mf_hal_dropped_irq_events(void);

/* ---- Primitives (bus_id addressed). Negative / ESP_ERR_* on unknown bus or kind mismatch. ---- */

int mf_hal_gpio_read(uint8_t bus_id);
esp_err_t mf_hal_gpio_write(uint8_t bus_id, int level);
esp_err_t mf_hal_i2c_write_read(uint8_t bus_id, uint8_t addr, const uint8_t *tx, size_t tx_len, uint8_t *rx,
                                size_t rx_len);
/* Also accepts an AC dimmer bus: duty_q16 is then its brightness, as for mf_hal_light_set(). */
esp_err_t mf_hal_pwm_set(uint8_t bus_id, uint32_t duty_q16);
esp_err_t mf_hal_adc_read_mv(uint8_t bus_id, int *mv);
int mf_hal_uart_write(uint8_t bus_id, const uint8_t *data, size_t len);
int mf_hal_uart_read(uint8_t bus_id, uint8_t *data, size_t max);
esp_err_t mf_hal_rmt_tx_pulses(uint8_t bus_id, const int32_t *pulses_us, size_t count, uint32_t carrier_hz);
esp_err_t mf_hal_rmt_write_leds(uint8_t bus_id, const uint8_t *rgb, size_t len);

/* ---- Light outputs linked to a Matter endpoint (cfg.link_ep of PWM and AC dimmer buses) ----
 *
 * Called on the CHIP task: never blocks on the bus lock, which I2C transactions hold for up to their timeout. */

/* brightness_q16: 0 = off, 1..65535 = lowest..full brightness. ESP_ERR_NOT_FOUND when no output is linked. */
esp_err_t mf_hal_light_set(uint16_t local_ep, uint32_t brightness_q16);
bool mf_hal_light_linked(uint16_t local_ep);
/* Mains tracking state of the AC dimmers; false when none is configured. */
bool mf_hal_mains_stats(mf_mains_stats_t *out);

/* ---- kv: string key/value store with debounced NVS write-back ---- */

#define MF_KV_MAX_KEY   15
#define MF_KV_MAX_VALUE 96

esp_err_t mf_kv_init(void);
/* Copies the value into out (NUL-terminated). Returns length, or -1 when the key does not exist. */
int mf_kv_get(const char *key, char *out, size_t out_len);
esp_err_t mf_kv_set(const char *key, const char *value);
/* Writes dirty entries back to NVS once they have been quiet for the debounce period (or when force). */
void mf_kv_flush(bool force);

#ifdef __cplusplus
}
#endif
