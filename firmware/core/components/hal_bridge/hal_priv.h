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

typedef struct {
    bool used;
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
        mf_cfg_pwm_t pwm;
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

/* Looks a bus up by id and kind; NULL when missing or of another kind. Caller holds g_mf_bus_lock. */
mf_bus_t *mf_hal_find(uint8_t bus_id, uint8_t kind);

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
esp_err_t hal_adc_open(mf_bus_t *b);
void hal_adc_close(mf_bus_t *b);
esp_err_t hal_uart_open(mf_bus_t *b);
void hal_uart_close(mf_bus_t *b);
esp_err_t hal_rmt_tx_open(mf_bus_t *b);
esp_err_t hal_rmt_led_open(mf_bus_t *b);
void hal_rmt_close(mf_bus_t *b);
