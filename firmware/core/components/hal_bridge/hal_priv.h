#pragma once

#include "driver/i2c_master.h"
#include "driver/rmt_tx.h"
#include "esp_adc/adc_cali.h"
#include "esp_adc/adc_oneshot.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"

#include "mf_abi.h"
#include "mf_hal.h"

#define MF_I2C_MAX_DEVS 8

/* `used`, and `parked` and `id` of a used slot, change only with both locks held (see "Locks" below); everything else
 * with g_mf_bus_lock. */
typedef struct {
    bool used;
    bool parked; /* light output kept running across a logic reload: accepts nothing until a new bus table adopts it */
    uint8_t id;
    uint8_t kind; /* mf_bus_kind_t */
    union {
        struct {
            mf_cfg_gpio_in_t cfg;
            uint8_t stable; /* logical level, 1 = active */
            bool pending;
            int64_t deadline_us;
        } in;
        mf_cfg_gpio_out_t out;
        struct {
            mf_cfg_i2c_t cfg;
            i2c_master_bus_handle_t bus;
            struct {
                uint8_t addr;
                i2c_master_dev_handle_t dev;
            } devs[MF_I2C_MAX_DEVS];
        } i2c;
        mf_cfg_pwm_t pwm; /* as received: parked outputs are matched against it */
        struct {
            mf_cfg_ac_dimmer_t cfg; /* as received, like pwm */
            uint8_t slot;
        } dim;
        struct {
            mf_cfg_adc_t cfg;
            adc_channel_t chan;
            adc_cali_handle_t cali;
        } adc;
        struct {
            mf_cfg_uart_t cfg;
            size_t last_len;
            int64_t last_change_us;
            bool reported;
        } uart;
        struct {
            mf_cfg_rmt_tx_t cfg;
            rmt_channel_handle_t chan;
            rmt_encoder_handle_t enc;
            uint32_t carrier_hz;
        } rmt;
        struct {
            mf_cfg_rmt_led_t cfg;
            rmt_channel_handle_t chan;
            rmt_encoder_handle_t enc;
        } led;
    } u;
} mf_bus_t;

extern mf_bus_t g_mf_buses[MF_HAL_MAX_BUSES];
extern SemaphoreHandle_t g_mf_bus_lock;

/* Looks a bus up by id and kind; NULL when missing, parked or of another kind. Caller holds either lock. */
mf_bus_t *mf_hal_find(uint8_t bus_id, uint8_t kind);

/* Locks. g_mf_bus_lock serialises opening, closing and transfers, and is held for as long as an I2C transaction takes.
 * hal_core.c has a second one, s_light_lock, held only for a table lookup plus a register write, so that the CHIP task
 * can set a brightness without waiting for a transfer. Order: g_mf_bus_lock, then s_light_lock. Writes to PWM and AC
 * dimmer outputs take s_light_lock alone. An output is published (`used`, not `parked`) under s_light_lock after it was
 * opened and unpublished before it is closed, so a write can never meet a half-open or closing output. */
#define HAL_LOCK()   xSemaphoreTake(g_mf_bus_lock, portMAX_DELAY)
#define HAL_UNLOCK() xSemaphoreGive(g_mf_bus_lock)

/* Per-kind open/close (called with g_mf_bus_lock held) */
esp_err_t hal_gpio_in_open(mf_bus_t *b);
esp_err_t hal_gpio_out_open(mf_bus_t *b);
void hal_gpio_close(mf_bus_t *b);
void hal_gpio_isr_queue_init(void);
bool hal_gpio_irq_receive(mf_hw_event_t *ev, TickType_t wait);
uint32_t hal_gpio_irq_dropped(void);

esp_err_t hal_i2c_open(mf_bus_t *b);
void hal_i2c_close(mf_bus_t *b);
esp_err_t hal_pwm_open(mf_bus_t *b);
void hal_pwm_close(mf_bus_t *b);
esp_err_t hal_ac_dimmer_open(mf_bus_t *b);
void hal_ac_dimmer_close(mf_bus_t *b);
/* Logs the state of the mains tracking; called at least every 100 ms */
void hal_ac_dimmer_service(int64_t now_us);
esp_err_t hal_adc_open(mf_bus_t *b);
void hal_adc_close(mf_bus_t *b);
esp_err_t hal_uart_open(mf_bus_t *b);
void hal_uart_close(mf_bus_t *b);
esp_err_t hal_rmt_tx_open(mf_bus_t *b);
esp_err_t hal_rmt_led_open(mf_bus_t *b);
void hal_rmt_close(mf_bus_t *b);

/* Brightness of a published light output (called with s_light_lock held) */
esp_err_t hal_pwm_set_duty(mf_bus_t *b, uint32_t duty_q16);
void hal_ac_dimmer_set(mf_bus_t *b, uint32_t brightness_q16);
