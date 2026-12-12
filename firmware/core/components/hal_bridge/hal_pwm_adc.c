/* PWM (LEDC) and ADC (oneshot, calibrated millivolts). */
#include "driver/gpio.h"
#include "driver/ledc.h"
#include "esp_log.h"

#include "hal_priv.h"

static const char *TAG = "mf_hal";

/* ---- PWM ---- */

esp_err_t hal_pwm_open(mf_bus_t *b)
{
    mf_cfg_pwm_t *c = &b->u.pwm;
    if (!c->resolution_bits) c->resolution_bits = 13;
    ledc_timer_config_t t = {
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .duty_resolution = (ledc_timer_bit_t)c->resolution_bits,
        .timer_num = (ledc_timer_t)c->timer,
        .freq_hz = c->freq_hz ? c->freq_hz : 1000,
        .clk_cfg = LEDC_AUTO_CLK,
    };
    esp_err_t err = ledc_timer_config(&t);
    if (err != ESP_OK) return err;
    ledc_channel_config_t ch = {
        .gpio_num = c->pin,
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .channel = (ledc_channel_t)c->channel,
        .intr_type = LEDC_INTR_DISABLE,
        .timer_sel = (ledc_timer_t)c->timer,
        .duty = 0,
        .hpoint = 0,
        .flags.output_invert = c->inverted ? 1 : 0,
    };
    return ledc_channel_config(&ch);
}

void hal_pwm_close(mf_bus_t *b)
{
    ledc_stop(LEDC_LOW_SPEED_MODE, (ledc_channel_t)b->u.pwm.channel, 0);
    gpio_reset_pin(b->u.pwm.pin);
}

esp_err_t mf_hal_pwm_set(uint8_t bus_id, uint32_t duty_q16)
{
    esp_err_t err = ESP_ERR_NOT_FOUND;
    HAL_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_PWM);
    if (b) {
        uint32_t max = (1u << b->u.pwm.resolution_bits) - 1;
        uint32_t duty = duty_q16 >= 0xFFFF ? max : (uint32_t)(((uint64_t)duty_q16 * max) >> 16);
        ledc_channel_t ch = (ledc_channel_t)b->u.pwm.channel;
        err = ledc_set_duty(LEDC_LOW_SPEED_MODE, ch, duty);
        if (err == ESP_OK) err = ledc_update_duty(LEDC_LOW_SPEED_MODE, ch);
    }
    HAL_UNLOCK();
    return err;
}

/* ---- ADC ---- */

static adc_oneshot_unit_handle_t s_adc_unit;
static int s_adc_users;

esp_err_t hal_adc_open(mf_bus_t *b)
{
    adc_unit_t unit;
    esp_err_t err = adc_oneshot_io_to_channel(b->u.adc.cfg.pin, &unit, &b->u.adc.chan);
    if (err != ESP_OK) return err;
    if (unit != ADC_UNIT_1) return ESP_ERR_NOT_SUPPORTED;
    if (!s_adc_unit) {
        adc_oneshot_unit_init_cfg_t ucfg = {.unit_id = ADC_UNIT_1};
        err = adc_oneshot_new_unit(&ucfg, &s_adc_unit);
        if (err != ESP_OK) return err;
    }
    s_adc_users++;
    static const adc_atten_t k_atten[] = {ADC_ATTEN_DB_12, ADC_ATTEN_DB_0, ADC_ATTEN_DB_2_5, ADC_ATTEN_DB_6, ADC_ATTEN_DB_12};
    adc_atten_t atten = k_atten[b->u.adc.cfg.atten < 5 ? b->u.adc.cfg.atten : 0];
    adc_oneshot_chan_cfg_t ccfg = {.atten = atten, .bitwidth = ADC_BITWIDTH_DEFAULT};
    err = adc_oneshot_config_channel(s_adc_unit, b->u.adc.chan, &ccfg);
#if ADC_CALI_SCHEME_CURVE_FITTING_SUPPORTED
    if (err == ESP_OK) {
        adc_cali_curve_fitting_config_t cal = {
            .unit_id = ADC_UNIT_1, .chan = b->u.adc.chan, .atten = atten, .bitwidth = ADC_BITWIDTH_DEFAULT};
        if (adc_cali_create_scheme_curve_fitting(&cal, &b->u.adc.cali) != ESP_OK) {
            ESP_LOGW(TAG, "ADC bus %u: no eFuse calibration, using linear estimate", b->id);
            b->u.adc.cali = NULL;
        }
    }
#endif
    return err;
}

void hal_adc_close(mf_bus_t *b)
{
#if ADC_CALI_SCHEME_CURVE_FITTING_SUPPORTED
    if (b->u.adc.cali) adc_cali_delete_scheme_curve_fitting(b->u.adc.cali);
#endif
    if (--s_adc_users <= 0 && s_adc_unit) {
        adc_oneshot_del_unit(s_adc_unit);
        s_adc_unit = NULL;
        s_adc_users = 0;
    }
}

esp_err_t mf_hal_adc_read_mv(uint8_t bus_id, int *mv)
{
    esp_err_t err = ESP_ERR_NOT_FOUND;
    HAL_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_ADC);
    if (b) {
        int raw = 0;
        err = adc_oneshot_read(s_adc_unit, b->u.adc.chan, &raw);
        if (err == ESP_OK) {
            if (b->u.adc.cali) {
                err = adc_cali_raw_to_voltage(b->u.adc.cali, raw, mv);
            } else {
                *mv = raw * 3300 / 4095;
            }
        }
    }
    HAL_UNLOCK();
    return err;
}
