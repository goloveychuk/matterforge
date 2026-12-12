/* MatterForge Core firmware entry point. */
#include <esp_log.h>
#include <nvs_flash.h>
#include <sdkconfig.h>

#include "mf_cluster_wrappers.h"
#include "mf_core.h"
#include "mf_hal.h"
#include "mf_stdlib_fingerprint.h"

static const char *TAG = "mf_core";

extern "C" void app_main()
{
    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        err = nvs_flash_init();
    }
    ESP_ERROR_CHECK(err);
    ESP_LOGI(TAG, "MatterForge Core: abi 0x%08lx, stdlib %s, %lu linked clusters", (unsigned long)MF_LOGIC_ABI_VERSION,
             MF_STDLIB_FINGERPRINT_HEX, (unsigned long)mf_core_cluster_count());

    ESP_ERROR_CHECK(mf_hal_init());
    ESP_ERROR_CHECK(mf_kv_init());
    if (mf_logic_init() != ESP_OK) ESP_LOGE(TAG, "logic loader unavailable: bundles will not run");
    static const mf_ota_hooks_t ota_hooks = {.apply_slot = vm_apply_slot};
    mf_ota_init(&ota_hooks);
    mf_vm_set_host_ops(matter_bridge_host_ops());

    ESP_ERROR_CHECK(matter_bridge_init());
    vm_task_start(); /* creates the EventBus queue before Matter can publish */
    ESP_ERROR_CHECK(matter_bridge_start());
    hw_dispatch_task_start();
    ota_storage_task_start();

#if CONFIG_MF_LOGIC_HTTP_ENABLE
    static const mf_logic_http_hooks_t hooks = {.status_extra = vm_status_json};
    if (mf_logic_http_start(&hooks) != ESP_OK) ESP_LOGW(TAG, "HTTP endpoint not started");
#else
    ESP_LOGI(TAG, "HTTP endpoint disabled: updates arrive through Matter OTA (BDX) only");
#endif
}
