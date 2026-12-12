/* UART (ring buffer, optional RS-485 half-duplex DE/RE) and RMT (IR pulse TX with carrier, WS2812 LEDs). */
#include <string.h>

#include "driver/gpio.h"
#include "driver/rmt_encoder.h"
#include "driver/uart.h"
#include "esp_rom_sys.h"

#include "hal_priv.h"

/* ---- UART ---- */

esp_err_t hal_uart_open(mf_bus_t *b)
{
    mf_cfg_uart_t *c = &b->u.uart.cfg;
    if (!c->port) c->port = UART_NUM_1;
    if (c->port >= UART_NUM_MAX) return ESP_ERR_INVALID_ARG;
    int rx_buf = c->rx_buf > UART_HW_FIFO_LEN(c->port) ? c->rx_buf : 512;
    uart_config_t cfg = {
        .baud_rate = (int)(c->baud ? c->baud : 115200),
        .data_bits = (uart_word_length_t)((c->data_bits >= 5 && c->data_bits <= 8) ? c->data_bits - 5 : UART_DATA_8_BITS),
        .parity = c->parity == 1 ? UART_PARITY_ODD : c->parity == 2 ? UART_PARITY_EVEN : UART_PARITY_DISABLE,
        .stop_bits = c->stop_bits == 2 ? UART_STOP_BITS_2 : UART_STOP_BITS_1,
        .flow_ctrl = UART_HW_FLOWCTRL_DISABLE,
        .source_clk = UART_SCLK_DEFAULT,
    };
    esp_err_t err = uart_driver_install(c->port, rx_buf, 0, 0, NULL, 0);
    if (err == ESP_OK) err = uart_param_config(c->port, &cfg);
    if (err == ESP_OK) {
        int rts = c->de_re == 0xFF ? UART_PIN_NO_CHANGE : c->de_re;
        err = uart_set_pin(c->port, c->tx, c->rx, rts, UART_PIN_NO_CHANGE);
    }
    if (err == ESP_OK && c->de_re != 0xFF) err = uart_set_mode(c->port, UART_MODE_RS485_HALF_DUPLEX);
    if (err != ESP_OK && uart_is_driver_installed(c->port)) uart_driver_delete(c->port);
    return err;
}

void hal_uart_close(mf_bus_t *b)
{
    if (uart_is_driver_installed(b->u.uart.cfg.port)) uart_driver_delete(b->u.uart.cfg.port);
}

int mf_hal_uart_write(uint8_t bus_id, const uint8_t *data, size_t len)
{
    int n = -1;
    HAL_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_UART);
    if (b) {
        n = uart_write_bytes(b->u.uart.cfg.port, data, len);
        /* RS-485: hold DE until the last stop bit has left the shifter */
        if (n > 0 && b->u.uart.cfg.de_re != 0xFF) uart_wait_tx_done(b->u.uart.cfg.port, pdMS_TO_TICKS(100));
    }
    HAL_UNLOCK();
    return n;
}

int mf_hal_uart_read(uint8_t bus_id, uint8_t *data, size_t max)
{
    int n = -1;
    HAL_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_UART);
    if (b) n = uart_read_bytes(b->u.uart.cfg.port, data, max, 0);
    HAL_UNLOCK();
    return n;
}

/* ---- RMT ---- */

#define RMT_IR_RES_HZ   1000000  /* 1 tick = 1 µs */
#define RMT_LED_RES_HZ  10000000 /* 1 tick = 100 ns */
#define RMT_MAX_SYMBOLS 64
#define RMT_MAX_LED_BYTES (3 * 256)

static rmt_symbol_word_t s_symbols[RMT_MAX_SYMBOLS];
static uint8_t s_led_buf[RMT_MAX_LED_BYTES];

static esp_err_t new_channel(uint8_t pin, uint32_t res_hz, rmt_channel_handle_t *chan)
{
    rmt_tx_channel_config_t cfg = {
        .gpio_num = pin,
        .clk_src = RMT_CLK_SRC_DEFAULT,
        .resolution_hz = res_hz,
        .mem_block_symbols = 48,
        .trans_queue_depth = 2,
    };
    return rmt_new_tx_channel(&cfg, chan);
}

esp_err_t hal_rmt_tx_open(mf_bus_t *b)
{
    esp_err_t err = new_channel(b->u.rmt.cfg.pin, RMT_IR_RES_HZ, &b->u.rmt.chan);
    rmt_copy_encoder_config_t ecfg = {};
    if (err == ESP_OK) err = rmt_new_copy_encoder(&ecfg, &b->u.rmt.enc);
    if (err == ESP_OK) err = rmt_enable(b->u.rmt.chan);
    return err;
}

esp_err_t hal_rmt_led_open(mf_bus_t *b)
{
    esp_err_t err = new_channel(b->u.led.cfg.pin, RMT_LED_RES_HZ, &b->u.led.chan);
    /* WS2812: T0H 0.3 µs / T0L 0.9 µs, T1H 0.9 µs / T1L 0.3 µs, MSB first */
    rmt_bytes_encoder_config_t ecfg = {
        .bit0 = {.level0 = 1, .duration0 = 3, .level1 = 0, .duration1 = 9},
        .bit1 = {.level0 = 1, .duration0 = 9, .level1 = 0, .duration1 = 3},
        .flags.msb_first = 1,
    };
    if (err == ESP_OK) err = rmt_new_bytes_encoder(&ecfg, &b->u.led.enc);
    if (err == ESP_OK) err = rmt_enable(b->u.led.chan);
    return err;
}

void hal_rmt_close(mf_bus_t *b)
{
    rmt_channel_handle_t chan = b->kind == MF_BUS_RMT_TX ? b->u.rmt.chan : b->u.led.chan;
    rmt_encoder_handle_t enc = b->kind == MF_BUS_RMT_TX ? b->u.rmt.enc : b->u.led.enc;
    if (chan) rmt_disable(chan);
    if (enc) rmt_del_encoder(enc);
    if (chan) rmt_del_channel(chan);
}

static esp_err_t set_carrier(mf_bus_t *b, uint32_t hz)
{
    if (hz == b->u.rmt.carrier_hz) return ESP_OK;
    rmt_disable(b->u.rmt.chan);
    esp_err_t err;
    if (hz) {
        uint8_t duty = b->u.rmt.cfg.carrier_duty_pct ? b->u.rmt.cfg.carrier_duty_pct : 33;
        rmt_carrier_config_t cc = {.frequency_hz = hz, .duty_cycle = duty / 100.0f};
        err = rmt_apply_carrier(b->u.rmt.chan, &cc);
    } else {
        err = rmt_apply_carrier(b->u.rmt.chan, NULL);
    }
    if (err == ESP_OK) b->u.rmt.carrier_hz = hz;
    rmt_enable(b->u.rmt.chan);
    return err;
}

static uint32_t clamp_ticks(int32_t us)
{
    uint32_t v = (uint32_t)(us < 0 ? -us : us);
    return v > 32767 ? 32767 : v;
}

esp_err_t mf_hal_rmt_tx_pulses(uint8_t bus_id, const int32_t *pulses_us, size_t count, uint32_t carrier_hz)
{
    if (count > 2 * RMT_MAX_SYMBOLS) return ESP_ERR_INVALID_SIZE;
    esp_err_t err = ESP_ERR_NOT_FOUND;
    HAL_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_RMT_TX);
    if (b) {
        err = set_carrier(b, carrier_hz ? carrier_hz : b->u.rmt.cfg.carrier_hz);
        /* Positive = mark (carrier on) for N µs, negative = space */
        size_t n_sym = (count + 1) / 2;
        for (size_t i = 0; i < n_sym; i++) {
            int32_t a = pulses_us[2 * i], c = 2 * i + 1 < count ? pulses_us[2 * i + 1] : 0;
            s_symbols[i].level0 = a > 0;
            s_symbols[i].duration0 = clamp_ticks(a);
            s_symbols[i].level1 = c > 0;
            s_symbols[i].duration1 = clamp_ticks(c);
        }
        rmt_transmit_config_t tc = {.loop_count = 0};
        if (err == ESP_OK)
            err = rmt_transmit(b->u.rmt.chan, b->u.rmt.enc, s_symbols, n_sym * sizeof(rmt_symbol_word_t), &tc);
        if (err == ESP_OK) err = rmt_tx_wait_all_done(b->u.rmt.chan, 1000);
    }
    HAL_UNLOCK();
    return err;
}

esp_err_t mf_hal_rmt_write_leds(uint8_t bus_id, const uint8_t *rgb, size_t len)
{
    if (len > RMT_MAX_LED_BYTES || len % 3) return ESP_ERR_INVALID_SIZE;
    esp_err_t err = ESP_ERR_NOT_FOUND;
    HAL_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_RMT_LED);
    if (b) {
        for (size_t i = 0; i < len; i += 3) {
            if (b->u.led.cfg.order == 1) {
                memcpy(&s_led_buf[i], &rgb[i], 3);
            } else {
                s_led_buf[i] = rgb[i + 1];
                s_led_buf[i + 1] = rgb[i];
                s_led_buf[i + 2] = rgb[i + 2];
            }
        }
        rmt_transmit_config_t tc = {.loop_count = 0};
        err = rmt_transmit(b->u.led.chan, b->u.led.enc, s_led_buf, len, &tc);
        if (err == ESP_OK) err = rmt_tx_wait_all_done(b->u.led.chan, 1000);
        esp_rom_delay_us(60); /* >= 50 µs reset/latch */
    }
    HAL_UNLOCK();
    return err;
}
