/* GPIO input (IRAM ISR -> internal-DRAM queue) and output. */
#include "driver/gpio.h"
#include "esp_attr.h"
#include "esp_log.h"
#include "freertos/FreeRTOS.h"
#include "freertos/queue.h"
#include "hal/gpio_ll.h"
#include "soc/gpio_struct.h"

#include "hal_priv.h"

#define IRQ_QUEUE_LEN 32

/* Everything the ISR touches is in internal DRAM; the queue storage is static so it can never land in PSRAM */
static DRAM_ATTR QueueHandle_t s_irq_q;
static DRAM_ATTR uint32_t s_irq_seq;
static DRAM_ATTR uint32_t s_irq_dropped;
static StaticQueue_t s_irq_q_struct;
static uint8_t s_irq_q_storage[IRQ_QUEUE_LEN * sizeof(mf_hw_event_t)];
static bool s_isr_service;

/* arg = bus_id | pin << 8. Only inline register reads + IRAM-resident FreeRTOS ISR APIs: zero XIP code. */
static void IRAM_ATTR gpio_isr(void *arg)
{
    uint32_t packed = (uint32_t)(uintptr_t)arg;
    uint32_t pin = packed >> 8;
    mf_hw_event_t ev;
    ev.type = MF_HW_EV_GPIO_EDGE;
    ev.bus_id = (uint8_t)packed;
    ev.level = (uint8_t)gpio_ll_get_level(&GPIO, pin);
    ev.pin = (uint8_t)pin;
    ev.tick = xTaskGetTickCountFromISR();
    ev.seq = s_irq_seq++;
    ev.reserved = 0;
    BaseType_t woken = pdFALSE;
    if (xQueueSendFromISR(s_irq_q, &ev, &woken) != pdTRUE) s_irq_dropped++;
    if (woken == pdTRUE) portYIELD_FROM_ISR();
}

void hal_gpio_isr_queue_init(void)
{
    if (!s_irq_q) s_irq_q = xQueueCreateStatic(IRQ_QUEUE_LEN, sizeof(mf_hw_event_t), s_irq_q_storage, &s_irq_q_struct);
}

bool hal_gpio_irq_receive(mf_hw_event_t *ev, TickType_t wait)
{
    return xQueueReceive(s_irq_q, ev, wait) == pdTRUE;
}

uint32_t hal_gpio_irq_dropped(void)
{
    return s_irq_dropped;
}

esp_err_t hal_gpio_in_open(mf_bus_t *b)
{
    const mf_cfg_gpio_in_t *c = &b->u.in.cfg;
    if (!GPIO_IS_VALID_GPIO(c->pin)) return ESP_ERR_INVALID_ARG;
    gpio_config_t io = {
        .pin_bit_mask = 1ULL << c->pin,
        .mode = GPIO_MODE_INPUT,
        .pull_up_en = c->pull == MF_PULL_UP ? GPIO_PULLUP_ENABLE : GPIO_PULLUP_DISABLE,
        .pull_down_en = c->pull == MF_PULL_DOWN ? GPIO_PULLDOWN_ENABLE : GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_ANYEDGE,
    };
    esp_err_t err = gpio_config(&io);
    if (err != ESP_OK) return err;
    if (!s_isr_service) {
        err = gpio_install_isr_service(ESP_INTR_FLAG_IRAM);
        if (err != ESP_OK && err != ESP_ERR_INVALID_STATE) return err;
        s_isr_service = true;
    }
    b->u.in.stable = (uint8_t)(gpio_get_level(c->pin) ^ (c->active_low ? 1 : 0));
    return gpio_isr_handler_add(c->pin, gpio_isr, (void *)(uintptr_t)(b->id | (uint32_t)c->pin << 8));
}

esp_err_t hal_gpio_out_open(mf_bus_t *b)
{
    const mf_cfg_gpio_out_t *c = &b->u.out;
    if (!GPIO_IS_VALID_OUTPUT_GPIO(c->pin)) return ESP_ERR_INVALID_ARG;
    gpio_config_t io = {
        .pin_bit_mask = 1ULL << c->pin,
        .mode = c->open_drain ? GPIO_MODE_OUTPUT_OD : GPIO_MODE_OUTPUT,
        .intr_type = GPIO_INTR_DISABLE,
    };
    gpio_set_level(c->pin, (c->initial_level ? 1 : 0) ^ (c->inverted ? 1 : 0));
    return gpio_config(&io);
}

void hal_gpio_close(mf_bus_t *b)
{
    uint8_t pin = b->kind == MF_BUS_GPIO_IN ? b->u.in.cfg.pin : b->u.out.pin;
    if (b->kind == MF_BUS_GPIO_IN) gpio_isr_handler_remove(pin);
    gpio_reset_pin(pin);
}

int mf_hal_gpio_read(uint8_t bus_id)
{
    int level = -1;
    HAL_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_GPIO_IN);
    if (b) {
        level = gpio_get_level(b->u.in.cfg.pin) ^ (b->u.in.cfg.active_low ? 1 : 0);
    } else if ((b = mf_hal_find(bus_id, MF_BUS_GPIO_OUT))) {
        level = gpio_get_level(b->u.out.pin) ^ (b->u.out.inverted ? 1 : 0);
    }
    HAL_UNLOCK();
    return level;
}

esp_err_t mf_hal_gpio_write(uint8_t bus_id, int level)
{
    esp_err_t err = ESP_ERR_NOT_FOUND;
    HAL_LOCK();
    mf_bus_t *b = mf_hal_find(bus_id, MF_BUS_GPIO_OUT);
    if (b) err = gpio_set_level(b->u.out.pin, (level ? 1 : 0) ^ (b->u.out.inverted ? 1 : 0));
    HAL_UNLOCK();
    return err;
}
