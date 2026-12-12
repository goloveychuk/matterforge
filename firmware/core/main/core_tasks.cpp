/* hw_irq_dispatch_task (HAL -> EventBus) and ota_storage_task (health gate + kv write-back). */
#include "esp_log.h"
#include "esp_ota_ops.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "sdkconfig.h"

#include "mf_core.h"
#include "mf_hal.h"

static const char *TAG = "mf_tasks";

static void hw_irq_dispatch_task(void *)
{
    mf_hal_event_t hev;
    for (;;) {
        if (!mf_hal_next_event(&hev, portMAX_DELAY)) continue;
        mf_event_t ev = {};
        ev.source_id = hev.bus_id;
        ev.origin = MF_ORIGIN_HARDWARE;
        ev.value = hev.value;
        switch (hev.kind) {
        case MF_HAL_EV_GPIO_CLICK: ev.source_kind = MF_SRC_GPIO_CLICK; break;
        case MF_HAL_EV_UART_FRAME: ev.source_kind = MF_SRC_UART_FRAME; break;
        default: continue; /* level changes are available through __mf.gpioRead() */
        }
        event_bus_publish(&ev);
    }
}

static void kv_shutdown_flush(void)
{
    mf_kv_flush(true);
}

static void ota_storage_task(void *)
{
    const int64_t gate_us = (int64_t)CONFIG_MF_LOGIC_HEALTH_GATE_MS * 1000;
    bool firmware_confirmed = false;
    esp_register_shutdown_handler(kv_shutdown_flush);
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(500));
        mf_kv_flush(false);
        int64_t now = esp_timer_get_time(), loaded_at;

        /* Logic health gate: PendingVerify -> Valid after 30 s without crash or watchdog trips */
        int slot = vm_running_slot(&loaded_at);
        if (slot >= 0 && mf_logic_slot_meta(slot).state == MF_SLOT_PENDING_VERIFY && now - loaded_at >= gate_us &&
            mf_vm_watchdog_trips() < 3 && mf_vm_loaded()) {
            mf_logic_mark_healthy(slot);
        }

        /* Firmware image health gate (bootloader app rollback) */
        if (!firmware_confirmed && now >= gate_us) {
            esp_ota_img_states_t state;
            const esp_partition_t *running = esp_ota_get_running_partition();
            if (esp_ota_get_state_partition(running, &state) == ESP_OK && state == ESP_OTA_IMG_PENDING_VERIFY) {
                esp_ota_mark_app_valid_cancel_rollback();
                ESP_LOGI(TAG, "firmware image %s confirmed after the health gate", running->label);
            }
            firmware_confirmed = true;
        }
    }
}

void hw_dispatch_task_start(void)
{
    xTaskCreate(hw_irq_dispatch_task, "hw_irq_dispatch", 3072, nullptr, 6, nullptr);
}

void ota_storage_task_start(void)
{
    xTaskCreate(ota_storage_task, "ota_storage", 3072, nullptr, 2, nullptr);
}
