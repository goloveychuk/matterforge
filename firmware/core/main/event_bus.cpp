/* Origin-tagged EventBus (route table = Section 2 of the logic bundle) + Section 1 config parser. */
#include <string.h>

#include "esp_log.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/queue.h"

#include "mf_core.h"

static const char *TAG = "mf_bus";

#define MAX_PERIODIC 16

static const uint8_t *s_routes; /* XIP: points into the mapped bundle */
static uint16_t s_route_count;
static struct {
    uint16_t route_index;
    int64_t due_us;
    uint32_t period_us;
} s_periodic[MAX_PERIODIC];
static uint8_t s_periodic_count;
static uint32_t s_dropped_hops;
static bool s_in_attr_event; /* vm_task only */

static mf_route_entry_t route_at(uint16_t i)
{
    mf_route_entry_t r;
    memcpy(&r, s_routes + 2 + (size_t)i * sizeof(r), sizeof(r)); /* entries are unaligned in flash */
    return r;
}

bool event_bus_publish(const mf_event_t *ev)
{
    if (ev->hops >= MF_EVENT_MAX_HOPS) {
        s_dropped_hops++;
        ESP_LOGW(TAG, "event (kind %u src %u origin 0x%lx) dropped: %u hops (echo loop?)", ev->source_kind,
                 ev->source_id, (unsigned long)ev->origin, ev->hops);
        return false;
    }
    vm_msg_t msg = {};
    msg.type = VM_MSG_EVENT;
    msg.ev = *ev;
    if (!g_vm_queue || xQueueSend(g_vm_queue, &msg, 0) != pdTRUE) {
        ESP_LOGW(TAG, "vm queue full, event dropped");
        return false;
    }
    return true;
}

void event_bus_set_routes(const uint8_t *routes, size_t len)
{
    s_routes = NULL;
    s_route_count = 0;
    s_periodic_count = 0;
    if (routes && len >= 2) {
        uint16_t n = mf_rd16(routes);
        if (2 + (size_t)n * sizeof(mf_route_entry_t) > len) {
            ESP_LOGE(TAG, "route table truncated (%u routes, %u bytes)", n, (unsigned)len);
            return;
        }
        s_routes = routes;
        s_route_count = n;
    }
    int64_t now = esp_timer_get_time();
    for (uint16_t i = 0; i < s_route_count && s_periodic_count < MAX_PERIODIC; i++) {
        mf_route_entry_t r = route_at(i);
        if (r.source_kind == MF_SRC_TIMER_INTERVAL && r.param) {
            uint32_t period = (uint32_t)r.param * 100000u; /* param = interval in 100 ms units */
            s_periodic[s_periodic_count++] = {i, now + period, period};
        } else if (r.source_kind == MF_SRC_DRIVER_POLL && r.param) {
            uint32_t period = (uint32_t)r.param * 1000000u; /* param = poll period in seconds */
            s_periodic[s_periodic_count++] = {i, now + period, period};
        }
    }
    ESP_LOGI(TAG, "%u routes (%u periodic)", s_route_count, s_periodic_count);
}

static void dispatch(const mf_route_entry_t &r, const mf_event_t *ev)
{
    /* Self-origin suppression: a lambda never re-triggers itself through its own side effects */
    if (ev->origin == MF_ORIGIN_JS_LAMBDA_BASE + r.handler_id) return;
    mf_vm_set_event_hops(ev->hops);
    s_in_attr_event = ev->source_kind == MF_SRC_MATTER_ATTR;
    mf_vm_dispatch(r.handler_id, ev->value);
    s_in_attr_event = false;
}

bool event_bus_in_attr_event(void)
{
    return s_in_attr_event;
}

void event_bus_route(const mf_event_t *ev)
{
    for (uint16_t i = 0; i < s_route_count; i++) {
        mf_route_entry_t r = route_at(i);
        if (r.source_kind != ev->source_kind || r.source_id != ev->source_id) continue;
        if (ev->source_kind == MF_SRC_MATTER_ATTR && r.param != 0xFFFF && r.param != (ev->param & 0xFFFF)) continue;
        dispatch(r, ev);
    }
}

int64_t event_bus_next_periodic_us(void)
{
    int64_t now = esp_timer_get_time(), best = -1;
    for (uint8_t i = 0; i < s_periodic_count; i++) {
        int64_t d = s_periodic[i].due_us - now;
        if (d < 0) d = 0;
        if (best < 0 || d < best) best = d;
    }
    return best;
}

void event_bus_run_periodic(void)
{
    int64_t now = esp_timer_get_time();
    for (uint8_t i = 0; i < s_periodic_count; i++) {
        if (s_periodic[i].due_us > now) continue;
        s_periodic[i].due_us += s_periodic[i].period_us;
        if (s_periodic[i].due_us < now) s_periodic[i].due_us = now + s_periodic[i].period_us;
        mf_route_entry_t r = route_at(s_periodic[i].route_index);
        mf_event_t ev = {};
        ev.source_kind = r.source_kind;
        ev.origin = MF_ORIGIN_HARDWARE;
        ev.value = (double)((esp_timer_get_time() / 1000) & 0x3FFFFFFF);
        dispatch(r, &ev);
        if (!s_routes) return; /* the handler triggered a rollback */
    }
}

esp_err_t mf_parse_config(const uint8_t *cfg, size_t len, mf_logic_config_t *out, const char **err)
{
    memset(out, 0, sizeof(*out));
    if (len == 0) return ESP_OK; /* logic-only bundle: no endpoints, no buses */
    size_t off = 4;
    if (len < 4) {
        *err = "config section shorter than its 4-byte header";
        return ESP_ERR_INVALID_SIZE;
    }
    uint16_t n_ep = mf_rd16(cfg), n_bus = mf_rd16(cfg + 2);
    if (n_ep > MF_MAX_ENDPOINTS) {
        *err = "too many endpoints for this firmware (sdk-manifest limits.max_device_endpoints)";
        return ESP_ERR_INVALID_SIZE;
    }
#define NEED(n)                                     \
    do {                                            \
        if (off + (n) > len) {                      \
            *err = "config endpoint table truncated"; \
            return ESP_ERR_INVALID_SIZE;            \
        }                                           \
    } while (0)
    for (uint16_t i = 0; i < n_ep; i++) {
        mf_endpoint_cfg_t *e = &out->endpoints[i];
        NEED(5);
        e->local_id = mf_rd16(cfg + off);
        e->device_type_id = mf_rd16(cfg + off + 2);
        e->slug_len = cfg[off + 4];
        off += 5;
        NEED(e->slug_len + 1u);
        e->slug = (const char *)cfg + off;
        off += e->slug_len;
        e->name_len = cfg[off++];
        NEED(e->name_len + 1u);
        e->name = (const char *)cfg + off;
        off += e->name_len;
        e->cluster_count = cfg[off++];
        NEED(e->cluster_count * 4u);
        e->cluster_ids = cfg + off;
        off += e->cluster_count * 4u;
        if (e->local_id == 0 || e->slug_len == 0) {
            *err = "endpoint local_id and slug must be non-empty";
            return ESP_ERR_INVALID_ARG;
        }
    }
#undef NEED
    out->endpoint_count = n_ep;
    out->bus_count = n_bus;
    out->buses = cfg + off;
    out->buses_len = len - off;
    return ESP_OK;
}
