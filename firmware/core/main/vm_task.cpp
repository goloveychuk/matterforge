/* vm_task: boot-time bundle selection, EventBus routing, timers, live hot-reload and watchdog rollback. */
#include <stdio.h>
#include <string.h>

#include "esp_log.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/queue.h"

#include "mf_cluster_wrappers.h"
#include "mf_core.h"
#include "mf_hal.h"

static const char *TAG = "vm_task";

#define VM_QUEUE_LEN       24
#define MAX_WATCHDOG_TRIPS 3

QueueHandle_t g_vm_queue;

static int s_slot = MF_LOGIC_SLOT_NONE; /* slot whose bytecode is running */
static mf_logic_view_t s_view;
static mf_logic_config_t s_cfg;
static volatile int64_t s_loaded_at_us;

/* Parks the light outputs instead of closing them, for the bundle that starts next. Every path that ends without a
 * running bundle has to release them with mf_hal_reset(false). */
static void stop_bundle(void)
{
    matter_bridge_set_vm_ready(false);
    mf_vm_unload();
    event_bus_set_routes(NULL, 0, NULL);
    mf_hal_reset(true);
}

/* Configures HAL buses, Matter endpoints (when allowed), routes, and runs the bytecode of a verified bundle. After a
 * failure the caller starts another bundle or calls mf_hal_reset(false), see stop_bundle(). */
static esp_err_t start_bundle(int slot, const mf_logic_view_t *view, char *msg, size_t msg_len)
{
    const char *err = NULL;
    mf_logic_config_t cfg;
    stop_bundle();
    if (mf_parse_config(view->config, view->config_len, &cfg, &err) != ESP_OK) {
        snprintf(msg, msg_len, "config: %s", err);
        return ESP_ERR_INVALID_ARG;
    }
    /* Hard cluster check: never bring up a bundle whose endpoints need a cluster this firmware did not link */
    for (uint16_t i = 0; i < cfg.endpoint_count; i++) {
        const mf_endpoint_cfg_t *e = &cfg.endpoints[i];
        for (uint8_t c = 0; c < e->cluster_count; c++) {
            uint32_t id = mf_rd32(e->cluster_ids + 4 * c);
            if (!mf_core_has_cluster(id)) {
                snprintf(msg, msg_len,
                         "config: endpoint '%.*s' needs cluster 0x%04lx, which is not linked into this firmware "
                         "(send an MFOT with a relinked firmware)",
                         e->slug_len, e->slug, (unsigned long)id);
                return ESP_ERR_NOT_SUPPORTED;
            }
        }
    }
    if (mf_hal_configure(cfg.buses, cfg.buses_len, cfg.bus_count) < 0) {
        snprintf(msg, msg_len, "config: malformed bus table");
        return ESP_ERR_INVALID_ARG;
    }
    /* Endpoints are created once per boot; topology changes go through a reboot (see vm_reload) */
    if (cfg.endpoint_count && !matter_bridge_has_endpoints()) matter_bridge_instantiate(&cfg);
    light_link_sync(); /* before the VM: the lamps do not depend on it */
    event_bus_set_routes(view->routes, view->routes_len, &cfg);
    /* The VM's own error: ESP_ERR_NO_MEM means "short of RAM", not "bad bundle" */
    esp_err_t vm_err = mf_vm_load_bytecode(view->bytecode, view->bytecode_len);
    if (vm_err != ESP_OK) {
        snprintf(msg, msg_len, "js: %s", mf_vm_last_error());
        stop_bundle();
        return vm_err;
    }
    s_slot = slot;
    s_view = *view;
    s_cfg = cfg;
    s_loaded_at_us = esp_timer_get_time();
    mf_vm_reset_watchdog_trips();
    matter_bridge_set_vm_ready(true);
    return ESP_OK;
}

static void boot_load(void)
{
    char msg[160];
    for (int attempt = 0; attempt < MF_LOGIC_SLOT_COUNT; attempt++) {
        int slot;
        mf_logic_view_t view;
        const char *err = NULL;
        esp_err_t selected = mf_logic_select_boot(&slot, &view, &err);
        mf_ota_resolve_logic_rollback(); /* it gives up on slots that crashed */
        if (selected != ESP_OK) {
            ESP_LOGW(TAG, "no runnable logic bundle (%s): Core idles until a Matter OTA / POST /api/ota",
                     err ? err : "?");
            break;
        }
        if (start_bundle(slot, &view, msg, sizeof(msg)) == ESP_OK) return;
        ESP_LOGE(TAG, "slot %d failed to start: %s", slot, msg);
        ota_rollback_on_logic_failure(slot, msg); /* firmware on trial: both layers roll back (no return) */
        mf_logic_set_state(slot, MF_SLOT_INVALID);
        mf_ota_resolve_logic_rollback();
        mf_logic_unmap(slot);
    }
    mf_hal_reset(false);
}

static void handle_reload(vm_reload_req_t *req)
{
    const mf_logic_view_t *nv = req->view;
    bool topology_changed = s_slot >= 0 ? memcmp(nv->hdr->topology_hash, s_view.hdr->topology_hash, 16) != 0
                                        : matter_bridge_has_endpoints();
    if (topology_changed && matter_bridge_has_endpoints()) {
        /* Matter endpoints cannot be re-shaped under live subscriptions: activate on the next boot */
        mf_logic_set_active(req->slot);
        *req->reboot = true;
        req->result = ESP_OK;
        return;
    }
    int old_slot = s_slot;
    mf_logic_view_t old_view = s_view;
    req->result = start_bundle(req->slot, nv, req->msg, req->msg_len);
    if (req->result == ESP_OK) {
        mf_logic_set_active(req->slot);
        if (old_slot >= 0 && old_slot != req->slot) mf_logic_unmap(old_slot);
        ESP_LOGI(TAG, "live reload: slot %d -> %d", old_slot, req->slot);
    } else if (old_slot >= 0) {
        char ignored[64];
        ESP_LOGW(TAG, "live reload failed (%s): restoring slot %d", req->msg, old_slot);
        if (start_bundle(old_slot, &old_view, ignored, sizeof(ignored)) != ESP_OK) mf_hal_reset(false);
    } else {
        mf_hal_reset(false);
    }
}

/* 3 watchdog trips: the running bundle is declared Invalid and the previous Valid one takes over live */
static void watchdog_rollback(void)
{
    int bad = s_slot, other = 1 - bad;
    ESP_LOGE(TAG, "rollback: slot %d tripped the %d ms watchdog %d times", bad, MF_VM_SLICE_MS, MAX_WATCHDOG_TRIPS);
    ota_rollback_on_logic_failure(bad, "watchdog"); /* firmware on trial: both layers roll back (no return) */
    mf_logic_view_t old_view = s_view;
    stop_bundle();
    s_slot = MF_LOGIC_SLOT_NONE;
    mf_logic_set_state(bad, MF_SLOT_INVALID);
    mf_ota_resolve_logic_rollback();

    mf_logic_view_t view;
    const char *err;
    char msg[96];
    if (mf_logic_slot_meta(other).state == MF_SLOT_VALID && mf_logic_slot_bootable(other) &&
        mf_logic_map(other, &view, &err) == ESP_OK) {
        if (memcmp(view.hdr->topology_hash, old_view.hdr->topology_hash, 16) != 0) {
            mf_logic_set_active(other);
            ESP_LOGW(TAG, "previous bundle has another topology: restarting");
            esp_restart();
        }
        if (start_bundle(other, &view, msg, sizeof(msg)) == ESP_OK) {
            mf_logic_set_active(other);
        } else {
            ESP_LOGE(TAG, "previous bundle failed too (%s): running without logic", msg);
        }
    }
    if (s_slot == MF_LOGIC_SLOT_NONE) mf_hal_reset(false);
    mf_logic_unmap(bad);
}

static void vm_task(void *)
{
    boot_load();
    vm_msg_t msg;
    for (;;) {
        int64_t next = mf_vm_timer_next_due_us();
        int64_t periodic = event_bus_next_periodic_us();
        if (next < 0 || (periodic >= 0 && periodic < next)) next = periodic;
        TickType_t wait = pdMS_TO_TICKS(1000);
        if (next >= 0 && next < 1000000) wait = pdMS_TO_TICKS(next / 1000);

        bool received = xQueueReceive(g_vm_queue, &msg, wait) == pdTRUE;
        if (received && msg.type == VM_MSG_EVENT) event_bus_received(&msg.ev);
        matter_bridge_publish_unsent(); /* before the handler: a fade would fill the space again while it runs */
        if (received) {
            if (msg.type == VM_MSG_EVENT) {
                event_bus_route(&msg.ev);
            } else if (msg.type == VM_MSG_RELOAD) {
                handle_reload(msg.reload);
                xSemaphoreGive(msg.reload->done);
            }
        }
        mf_vm_run_due_timers();
        event_bus_run_periodic();
        if (s_slot >= 0 && mf_vm_watchdog_trips() >= MAX_WATCHDOG_TRIPS) watchdog_rollback();
    }
}

void vm_task_start(void)
{
    static StaticQueue_t q;
    static uint8_t storage[VM_QUEUE_LEN * sizeof(vm_msg_t)];
    if (!g_vm_queue) g_vm_queue = xQueueCreateStatic(VM_QUEUE_LEN, sizeof(vm_msg_t), storage, &q);
    /* 8 KB: boot-time Ed25519 verification runs here before the VM starts */
    xTaskCreate(vm_task, "vm_task", 8192, nullptr, 4, nullptr);
}

esp_err_t vm_apply_slot(int slot, const mf_logic_view_t *view, bool *reboot, char *msg, size_t msg_len)
{
    vm_reload_req_t req = {};
    req.slot = slot;
    req.view = view;
    req.reboot = reboot;
    req.msg = msg;
    req.msg_len = msg_len;
    req.result = ESP_FAIL;
    req.done = xSemaphoreCreateBinary();
    if (!req.done) return ESP_ERR_NO_MEM;
    vm_msg_t m = {};
    m.type = VM_MSG_RELOAD;
    m.reload = &req;
    xQueueSend(g_vm_queue, &m, portMAX_DELAY);
    xSemaphoreTake(req.done, portMAX_DELAY);
    vSemaphoreDelete(req.done);
    return req.result;
}

int vm_running_slot(int64_t *loaded_at_us)
{
    *loaded_at_us = s_loaded_at_us;
    return s_slot;
}

size_t vm_status_json(char *buf, size_t len)
{
    char err[96];
    size_t n = 0;
    for (const char *p = mf_vm_last_error(); *p && n + 1 < sizeof(err); p++) err[n++] = (*p == '"' || *p == '\\') ? '\'' : *p;
    err[n] = 0;
    int w = snprintf(buf, len,
                     "\"vm_loaded\":%s,\"running_slot\":%d,\"watchdog_trips\":%u,\"endpoints\":%u,\"buses\":%u,"
                     "\"js_last_error\":\"%s\",\"dropped_irq_events\":%u,",
                     mf_vm_loaded() ? "true" : "false", s_slot, (unsigned)mf_vm_watchdog_trips(),
                     matter_bridge_endpoint_count(), s_cfg.bus_count, err, (unsigned)mf_hal_dropped_irq_events());
    return w < 0 ? 0 : ((size_t)w < len ? (size_t)w : len - 1);
}
