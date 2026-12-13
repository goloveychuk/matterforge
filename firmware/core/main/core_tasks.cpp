/* hw_irq_dispatch_task (HAL -> EventBus) and ota_storage_task (firmware + logic health gate, kv write-back). */
#include <stdio.h>

#include "esp_heap_caps.h"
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

static bool firmware_on_trial(const esp_partition_t **running)
{
    esp_ota_img_states_t state;
    *running = esp_ota_get_running_partition();
    return esp_ota_get_state_partition(*running, &state) == ESP_OK && state == ESP_OTA_IMG_PENDING_VERIFY;
}

static void rollback_firmware(const esp_partition_t *running, int slot, const char *why)
{
    ESP_LOGE(TAG, "firmware %s is on trial and its logic failed (%s): rolling back firmware + logic", running->label,
             why);
    /* Logic installed together with this image (MFOT) goes with it; an unbound bundle stays for the old image */
    if (slot >= 0 && mf_logic_slot_meta(slot).bound_ota == mf_logic_running_ota() &&
        mf_logic_running_ota() != MF_LOGIC_BOUND_ANY) {
        mf_logic_set_state(slot, MF_SLOT_INVALID);
    }
    esp_ota_mark_app_invalid_rollback_and_reboot(); /* restarts into the previous image on success */
    ESP_LOGE(TAG, "esp_ota_mark_app_invalid_rollback_and_reboot failed: no previous image to return to");
}

bool ota_rollback_on_logic_failure(int slot, const char *why)
{
    const esp_partition_t *running;
    if (!firmware_on_trial(&running) || !mf_logic_slot_bootable(slot)) return false;
    rollback_firmware(running, slot, why);
    return true;
}

/* One line per boot at the health gate, so every hardware run reports the RAM margin it actually had. Warning level
 * because the release SDKs log at WARN. Stack values are the minimum free bytes each task ever had. */
static void log_heap_health(void)
{
    static const char *const k_tasks[] = {"vm_task", "matter_task", "hw_irq_dispatch", "ota_storage"};
    char stacks[96];
    size_t n = 0;
    for (const char *name : k_tasks) {
        TaskHandle_t t = xTaskGetHandle(name);
        if (t && n < sizeof(stacks))
            n += snprintf(stacks + n, sizeof(stacks) - n, " %s=%u", name, (unsigned)uxTaskGetStackHighWaterMark(t));
    }
    ESP_LOGW(TAG, "health: heap free=%u min=%u largest=%u; stack free:%s", (unsigned)esp_get_free_heap_size(),
             (unsigned)esp_get_minimum_free_heap_size(),
             (unsigned)heap_caps_get_largest_free_block(MALLOC_CAP_INTERNAL | MALLOC_CAP_8BIT), stacks);
}

static void ota_storage_task(void *)
{
    const int64_t gate_us = (int64_t)CONFIG_MF_LOGIC_HEALTH_GATE_MS * 1000;
    bool firmware_decided = false;
    esp_register_shutdown_handler(kv_shutdown_flush);
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(500));
        mf_kv_flush(false);
        int64_t now = esp_timer_get_time(), loaded_at;

        /* Logic health gate: PendingVerify -> Valid after 30 s without crash or watchdog trips */
        int slot = vm_running_slot(&loaded_at);
        bool logic_healthy = mf_vm_loaded() && mf_vm_watchdog_trips() < 3;
        if (slot >= 0 && mf_logic_slot_meta(slot).state == MF_SLOT_PENDING_VERIFY && now - loaded_at >= gate_us &&
            logic_healthy) {
            mf_logic_mark_healthy(slot);
        }

        /* Firmware image health gate (bootloader app rollback): a new image is only confirmed once its logic runs
         * healthily (or the device is blank); otherwise firmware and its bound logic roll back together */
        if (!firmware_decided && now >= gate_us) {
            log_heap_health();
            const esp_partition_t *running;
            if (firmware_on_trial(&running)) {
                if (logic_healthy || mf_logic_slots_blank()) {
                    esp_ota_mark_app_valid_cancel_rollback();
                    mf_ota_firmware_confirmed();
                    ESP_LOGI(TAG, "firmware image %s confirmed after the health gate (%s)", running->label,
                             logic_healthy ? "logic running" : "blank device");
                } else {
                    rollback_firmware(running, slot, mf_vm_loaded() ? "watchdog trips" : "no logic bundle running");
                }
            }
            firmware_decided = true;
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
