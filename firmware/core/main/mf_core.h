/*
 * MatterForge Core: task topology + EventBus.
 *
 *   hw_irq_dispatch_task  debounced HAL events (GPIO click, UART frame) -> EventBus
 *   matter_task           Bridge/Aggregator EP1, bridged endpoint lifecycle, attribute writes (chip stack lock)
 *   vm_task               owns mquickjs + routes: EventBus routing, timers, periodic routes, hot reload, rollback
 *   CHIP task             Matter stack; also drives the linked light outputs (light_link.cpp), so they need no VM
 *   ota_storage_task      30 s health gate (logic slot + firmware image, rolled back together), kv write-back
 *
 * OTA: Matter BDX (MfOtaImageProcessor, mf_matter_ota.cpp) and HTTP POST /api/ota (Wi-Fi only) both stream into
 * the unified signed mf_ota engine (components/logic_loader/mf_ota.h).
 *
 * Every EventBus event carries an mf_origin_t and a hop count: routes never re-trigger the lambda that caused
 * the event (self-origin suppression), chains stop after MF_EVENT_MAX_HOPS, and Matter attribute events are
 * only published when the Shadow Attribute Cache value actually changes.
 */
#pragma once

#include <stddef.h>
#include <stdint.h>

#include "esp_err.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "sdkconfig.h"

#include "mf_abi.h"
#include "mf_logic.h"
#include "mf_ota.h"
#include "mf_vm.h"

/* Device endpoints a bundle may declare: every esp_matter endpoint is dynamic, minus root EP0 and aggregator EP1
 * (14 on ESP32-C6, 6 on ESP32-H2; exported as sdk-manifest.json limits.max_device_endpoints) */
#define MF_MAX_ENDPOINTS (CONFIG_ESP_MATTER_MAX_DYNAMIC_ENDPOINT_COUNT - 2)

/* ---- Parsed Section 1 (config): zero-copy views into the memory-mapped bundle ---- */

typedef struct {
    uint16_t local_id;
    uint16_t device_type_id;
    const char *slug;
    uint8_t slug_len;
    const char *name;
    uint8_t name_len;
    const uint8_t *cluster_ids; /* cluster_count x u32 little-endian (unaligned) */
    uint8_t cluster_count;
} mf_endpoint_cfg_t;

typedef struct {
    mf_endpoint_cfg_t endpoints[MF_MAX_ENDPOINTS];
    uint16_t endpoint_count;
    uint16_t bus_count;
    const uint8_t *buses;
    size_t buses_len;
} mf_logic_config_t;

esp_err_t mf_parse_config(const uint8_t *cfg, size_t len, mf_logic_config_t *out, const char **err);

static inline uint32_t mf_rd32(const uint8_t *p)
{
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static inline uint16_t mf_rd16(const uint8_t *p)
{
    return (uint16_t)(p[0] | p[1] << 8);
}

/* ---- EventBus ---- */

typedef struct {
    uint8_t source_kind; /* mf_route_source_kind_t */
    uint8_t hops;
    uint16_t source_id;  /* bus_id or local endpoint id */
    uint32_t param;      /* attribute id for MF_SRC_MATTER_ATTR */
    uint32_t origin;     /* mf_origin_t */
    uint32_t cluster_id;
    double value;
} mf_event_t;

/* Any task (not ISR). Returns false when the event did not fit into the vm queue. */
bool event_bus_publish(const mf_event_t *ev);
/* Any task: does a route watch this cluster of the endpoint? */
bool event_bus_watched(uint16_t local_ep, uint32_t cluster_id);
/* vm_task only. `cfg` is the config of the same bundle. NULL routes: remove all. */
void event_bus_set_routes(const uint8_t *routes, size_t len, const mf_logic_config_t *cfg);
/* For every event taken out of g_vm_queue, at once */
void event_bus_received(const mf_event_t *ev);
void event_bus_route(const mf_event_t *ev);
int64_t event_bus_next_periodic_us(void);
void event_bus_run_periodic(void);
/* A lambda is running because an attribute changed */
bool event_bus_in_attr_event(void);

/* ---- vm_task ---- */

typedef enum { VM_MSG_EVENT = 1, VM_MSG_RELOAD = 2 } vm_msg_type_t;

typedef struct {
    int slot;
    const mf_logic_view_t *view;
    bool *reboot;
    char *msg;
    size_t msg_len;
    esp_err_t result;
    SemaphoreHandle_t done;
} vm_reload_req_t;

typedef struct {
    uint8_t type;
    union {
        mf_event_t ev;
        vm_reload_req_t *reload;
    };
} vm_msg_t;

extern QueueHandle_t g_vm_queue;
void vm_task_start(void);
/* mf_ota hook: hands the verified slot to vm_task and waits for the live reload result */
esp_err_t vm_apply_slot(int slot, const mf_logic_view_t *view, bool *reboot, char *msg, size_t msg_len);
size_t vm_status_json(char *buf, size_t len);
/* For the health gate: slot currently executing and when it was loaded (esp_timer µs), -1 = none */
int vm_running_slot(int64_t *loaded_at_us);

esp_err_t mf_commissioning_init(void);
void mf_commissioning_print_codes(void);

/* ---- membership of MatterForge's own fabric (own_fabric.cpp) ---- */

void own_fabric_start(void); /* after esp_matter::start() */
/* CHIP task: the commissioning and fabric events of CHIP */
void own_fabric_event(uint16_t type);

/* ---- matter bridge ---- */

esp_err_t matter_bridge_init(void);  /* OTA glue + node + EP0 + aggregator EP1 (before esp_matter::start) */
esp_err_t matter_bridge_start(void); /* esp_matter::start + matter_task */
/* Creates/resumes the bridged endpoints of a bundle (blocks until matter_task is done) */
esp_err_t matter_bridge_instantiate(const mf_logic_config_t *cfg);
bool matter_bridge_has_endpoints(void);
uint16_t matter_bridge_endpoint_count(void);
void matter_bridge_set_vm_ready(bool ready);
/* matterSet/matterGet/matterInvoke implementation (Shadow Attribute Cache) handed to mf_vm */
const mf_vm_host_ops_t *matter_bridge_host_ops(void);
/* vm_task, when there can be space in g_vm_queue: sends the attribute events that did not fit into it */
void matter_bridge_publish_unsent(void);

/* ---- linked light outputs (light_link.cpp): OnOff + CurrentLevel -> mf_hal_light_set() ---- */

/* CHIP stack lock held. Registers an endpoint, linked or not. */
void light_link_add(uint16_t local_ep, uint16_t matter_ep);
/* CHIP stack lock held. Call for every attribute change, whatever its source; ignores all but OnOff and CurrentLevel. */
void light_link_attribute_changed(uint16_t matter_ep, uint32_t cluster_id, uint32_t attribute_id);
/* vm_task, after the buses were (re)configured: brings every linked output to the current state of its endpoint. Takes
 * the CHIP stack lock. */
void light_link_sync(void);

/* ---- Matter OTA (mf_matter_ota.cpp) ---- */

/* MfConfigurationManager (SoftwareVersion = mf_ota sw_ver) + MfOtaImageProcessor bound to gDownloader, registered
 * with esp_matter_ota_requestor_set_config(). Must run before node::create() and esp_matter::start(). */
esp_err_t mf_matter_ota_init(void);

/* ---- other tasks ---- */

void hw_dispatch_task_start(void);
void ota_storage_task_start(void);
/* A logic slot failed to start or tripped the watchdog 3x. When the running firmware is still on trial
 * (ESP_OTA_IMG_PENDING_VERIFY) both layers roll back together: the slot is invalidated if it is bound to this
 * image and the bootloader returns to the previous one (does not return). Returns false otherwise. */
bool ota_rollback_on_logic_failure(int slot, const char *why);
