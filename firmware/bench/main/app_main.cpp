#include <esp_err.h>
#include <esp_log.h>
#include <nvs_flash.h>
#include <freertos/FreeRTOS.h>
#include <freertos/task.h>

#include <esp_matter.h>
#include <esp_matter_endpoint.h>

#if CHIP_DEVICE_CONFIG_ENABLE_THREAD
#include <esp_openthread_types.h>
#include <platform/ESP32/OpenthreadLauncher.h>
#endif

#if CONFIG_ENABLE_MQUICKJS
#include <esp_mqjs.h>
#endif

using namespace esp_matter;
using namespace esp_matter::endpoint;

#if CONFIG_BENCH_12_CLUSTERS
// The upstream door-lock server leaves this hook to the application
void emberAfDoorLockClusterInitCallback(chip::EndpointId) {}
#endif

#if CONFIG_ENABLE_MQUICKJS
static void js_task(void *)
{
    esp_mqjs_eval("var s = 0; for (var i = 0; i < 10; i++) s += i; print('mqjs', s, Date.now());",
                  CONFIG_MQUICKJS_MEM_SIZE);
    vTaskDelete(nullptr);
}
#endif

static void app_event_cb(const ChipDeviceEvent *event, intptr_t arg) {}

static esp_err_t app_attribute_update_cb(attribute::callback_type_t type, uint16_t endpoint_id, uint32_t cluster_id,
                                         uint32_t attribute_id, esp_matter_attr_val_t *val, void *priv_data)
{
    return ESP_OK;
}

static esp_err_t app_identification_cb(identification::callback_type_t type, uint16_t endpoint_id, uint8_t effect_id,
                                       uint8_t effect_variant, void *priv_data)
{
    return ESP_OK;
}

extern "C" void app_main()
{
    nvs_flash_init();

    node::config_t node_config;
    node_t *node = node::create(&node_config, app_attribute_update_cb, app_identification_cb);
    if (!node) abort();

    on_off_light::config_t light_config;
    if (!on_off_light::create(node, &light_config, ENDPOINT_FLAG_NONE, nullptr)) abort();

#if CONFIG_BENCH_12_CLUSTERS
    // OnOff (above) + LevelControl + ColorControl, WindowCovering, FanControl, Thermostat, DoorLock,
    // ElectricalPowerMeasurement, Switch, TemperatureMeasurement, RelativeHumidity, OccupancySensing
    extended_color_light::config_t ecl; extended_color_light::create(node, &ecl, ENDPOINT_FLAG_NONE, nullptr);
    window_covering::config_t wc; window_covering::create(node, &wc, ENDPOINT_FLAG_NONE, nullptr);
    fan::config_t fan; fan::create(node, &fan, ENDPOINT_FLAG_NONE, nullptr);
    thermostat::config_t th; thermostat::create(node, &th, ENDPOINT_FLAG_NONE, nullptr);
    door_lock::config_t dl; door_lock::create(node, &dl, ENDPOINT_FLAG_NONE, nullptr);
    generic_switch::config_t sw; generic_switch::create(node, &sw, ENDPOINT_FLAG_NONE, nullptr);
    temperature_sensor::config_t ts; temperature_sensor::create(node, &ts, ENDPOINT_FLAG_NONE, nullptr);
    humidity_sensor::config_t hs; humidity_sensor::create(node, &hs, ENDPOINT_FLAG_NONE, nullptr);
    occupancy_sensor::config_t os; occupancy_sensor::create(node, &os, ENDPOINT_FLAG_NONE, nullptr);
    electrical_sensor::config_t es; electrical_sensor::create(node, &es, ENDPOINT_FLAG_NONE, nullptr);
#endif

#if CHIP_DEVICE_CONFIG_ENABLE_THREAD
    esp_openthread_platform_config_t ot_config = {
        .radio_config = { .radio_mode = RADIO_MODE_NATIVE },
        .host_config = { .host_connection_mode = HOST_CONNECTION_MODE_NONE },
        .port_config = { .storage_partition_name = "nvs", .netif_queue_size = 10, .task_queue_size = 10 },
    };
    set_openthread_platform_config(&ot_config);
#endif

    if (esp_matter::start(app_event_cb) != ESP_OK) abort();

#if CONFIG_ENABLE_MQUICKJS
    xTaskCreate(js_task, "js", 8192, nullptr, 5, nullptr);
#endif
}
