/*
 * matter_task: root EP0 + Bridge/Aggregator EP1, bridged endpoints created from the bundle config (stable
 * slug -> EndpointId mapping with a monotonic next_ep persisted in NVS), and the Shadow Attribute Cache that
 * backs __mf.matterGet/matterSet/matterInvoke.
 */
#include <math.h>
#include <stdio.h>
#include <string.h>

#include <esp_log.h>
#include <esp_matter.h>
#include <esp_matter_endpoint.h>
#include <freertos/queue.h>
#include <nvs.h>

#if CHIP_DEVICE_CONFIG_ENABLE_THREAD
#include <esp_openthread_types.h>
#include <platform/ESP32/OpenthreadLauncher.h>
#endif

#include "mf_cluster_wrappers.h"
#include "mf_core.h"
#include "mf_hal.h"

using namespace esp_matter;
using namespace esp_matter::endpoint;

/* In esp_matter's private esp_matter_nvs.h (version pinned in idf_component.yml) */
namespace esp_matter {
namespace attribute {
esp_err_t erase_val_in_nvs(uint16_t endpoint_id, uint32_t cluster_id, uint32_t attribute_id);
}
}

static const char *TAG = "mf_matter";

#define EP_NS          "mf_ep"
#define CACHE_ENTRIES  64
#define MT_QUEUE_LEN   16 /* a lambda can write many attributes at once while the CHIP task is busy */

/* ---- endpoint map ---- */

typedef struct {
    uint16_t local_id;
    uint16_t matter_id;
} ep_map_t;

static node_t *s_node;
static endpoint_t *s_aggregator;
static ep_map_t s_eps[MF_MAX_ENDPOINTS];
static uint16_t s_ep_count;
static uint16_t s_next_ep;
static volatile bool s_vm_ready;
static volatile bool s_vm_started; /* a bundle has run since boot */

/* ---- Shadow Attribute Cache ---- */

typedef struct {
    bool used;
    uint8_t kind;    /* 1 number, 2 boolean */
    uint8_t pending; /* writes of JS lambdas that matter_task has not finished yet: until then `value` is theirs */
    bool unsent;     /* the vm queue was full: an event with `value`, `hops` and `origin` is still to be sent */
    uint8_t hops;
    uint16_t local_ep;
    uint32_t cluster_id;
    uint32_t attr_id;
    uint32_t origin;
    double value; /* what JS reads, and what the last event says */
} shadow_t;

static shadow_t s_cache[CACHE_ENTRIES];
static uint8_t s_cache_next;
static portMUX_TYPE s_cache_mux = portMUX_INITIALIZER_UNLOCKED;

/* Held while a new value goes into the cache and its event into the vm queue: a task that runs in between would send its
 * event first, and handlers would end on the older value. Taken after the CHIP stack lock, never before it. */
static SemaphoreHandle_t s_news_lock;
static volatile bool s_unsent; /* an entry is `unsent`; written under s_news_lock */
struct NewsLock {
    NewsLock() { xSemaphoreTake(s_news_lock, portMAX_DELAY); }
    ~NewsLock() { xSemaphoreGive(s_news_lock); }
};

/* ---- matter_task queue ---- */

typedef enum { MT_APPLY = 1, MT_INSTANTIATE = 2 } mt_type_t;

typedef struct {
    uint8_t type;
    uint8_t hops; /* of the event that told about the write */
    bool was_on;
    uint16_t matter_ep;
    uint32_t cluster_id;
    uint32_t attr_id;
    double value;
    const mf_logic_config_t *cfg;
    SemaphoreHandle_t done;
    esp_err_t *result;
} mt_msg_t;

static QueueHandle_t s_mt_queue; /* only vm_task sends */
static SemaphoreHandle_t s_applied;

static uint16_t matter_for_local(uint16_t local)
{
    for (uint16_t i = 0; i < s_ep_count; i++) {
        if (s_eps[i].local_id == local) return s_eps[i].matter_id;
    }
    return 0xFFFF;
}

static uint16_t local_for_matter(uint16_t matter)
{
    for (uint16_t i = 0; i < s_ep_count; i++) {
        if (s_eps[i].matter_id == matter) return s_eps[i].local_id;
    }
    return 0;
}

/* s_cache_mux held */
static shadow_t *cache_find(uint16_t local, uint32_t cluster, uint32_t attr)
{
    for (int i = 0; i < CACHE_ENTRIES; i++) {
        shadow_t *e = &s_cache[i];
        if (e->used && e->local_ep == local && e->cluster_id == cluster && e->attr_id == attr) return e;
    }
    return NULL;
}

/* s_cache_mux held. Never takes an entry with pending writes; there are fewer of those than entries. One with an unsent
 * event only when there is nothing else. */
static shadow_t *cache_alloc(uint16_t local, uint32_t cluster, uint32_t attr, double value, uint8_t kind)
{
    shadow_t *slot;
    int tried = 0;
    do {
        slot = &s_cache[s_cache_next];
        s_cache_next = (s_cache_next + 1) % CACHE_ENTRIES;
    } while (slot->used && (slot->pending || (slot->unsent && tried++ < CACHE_ENTRIES)));
    *slot = {};
    slot->used = true;
    slot->kind = kind;
    slot->local_ep = local;
    slot->cluster_id = cluster;
    slot->attr_id = attr;
    slot->value = value;
    return slot;
}

/* A value of the data model, CHIP stack lock held. Returns true when it is news for JS (or was not cached yet). It is
 * not while writes of lambdas are pending: they come later and overwrite it, or else the end of the write reports it. */
static bool cache_store(uint16_t local, uint32_t cluster, uint32_t attr, double value, uint8_t kind)
{
    bool changed = true;
    taskENTER_CRITICAL(&s_cache_mux);
    shadow_t *slot = cache_find(local, cluster, attr);
    if (!slot) {
        cache_alloc(local, cluster, attr, value, kind);
    } else if (slot->pending) {
        changed = false;
    } else {
        changed = slot->value != value || slot->kind != kind;
        slot->value = value;
        slot->kind = kind;
    }
    taskEXIT_CRITICAL(&s_cache_mux);
    return changed;
}

/* A lambda writes `value`. *prev: in the current value in case it is not cached, out the value it replaces. Without
 * `repeat` nothing begins when both are equal. Returns true when a write is pending now. */
static bool cache_begin_write(uint16_t local, uint32_t cluster, uint32_t attr, double value, uint8_t kind, bool repeat,
                              double *prev)
{
    taskENTER_CRITICAL(&s_cache_mux);
    shadow_t *slot = cache_find(local, cluster, attr);
    if (!slot) slot = cache_alloc(local, cluster, attr, *prev, kind);
    *prev = slot->value;
    bool begin = repeat || slot->value != value;
    if (begin) {
        slot->value = value;
        slot->pending++;
    }
    taskEXIT_CRITICAL(&s_cache_mux);
    return begin;
}

/* The servers are done with a write that should have left `written` in the data model, and `model` is there. When no other
 * write is pending and that is something else (a Matter change came in between, or the write was refused or limited), JS
 * reads `model` from now on: returns true. What only rounding changed stays as JS wrote it, or writing the same value
 * again would look like a change. */
static bool cache_end_write(uint16_t local, uint32_t cluster, uint32_t attr, double written, double model)
{
    bool changed = false;
    taskENTER_CRITICAL(&s_cache_mux);
    shadow_t *slot = cache_find(local, cluster, attr);
    if (slot && slot->pending && --slot->pending == 0 && slot->value != model &&
        (written != model || fabs(slot->value - model) >= 1)) {
        slot->value = model;
        changed = true;
    }
    taskEXIT_CRITICAL(&s_cache_mux);
    return changed;
}

static uint8_t cache_load(uint16_t local, uint32_t cluster, uint32_t attr, double *value)
{
    uint8_t kind = 0;
    taskENTER_CRITICAL(&s_cache_mux);
    shadow_t *e = cache_find(local, cluster, attr);
    if (e) {
        *value = e->value;
        kind = e->kind;
    }
    taskEXIT_CRITICAL(&s_cache_mux);
    return kind;
}

/* ---- esp_matter_attr_val_t <-> double ---- */

static uint8_t val_to_double(const esp_matter_attr_val_t *v, double *out)
{
    switch (v->type & ~ESP_MATTER_VAL_NULLABLE_BASE) {
    case ESP_MATTER_VAL_TYPE_BOOLEAN: *out = v->val.b; return 2;
    case ESP_MATTER_VAL_TYPE_FLOAT: *out = v->val.f; return 1;
    case ESP_MATTER_VAL_TYPE_INT8: *out = v->val.i8; return 1;
    case ESP_MATTER_VAL_TYPE_UINT8:
    case ESP_MATTER_VAL_TYPE_ENUM8:
    case ESP_MATTER_VAL_TYPE_BITMAP8: *out = v->val.u8; return 1;
    case ESP_MATTER_VAL_TYPE_INT16: *out = v->val.i16; return 1;
    case ESP_MATTER_VAL_TYPE_UINT16:
    case ESP_MATTER_VAL_TYPE_ENUM16:
    case ESP_MATTER_VAL_TYPE_BITMAP16: *out = v->val.u16; return 1;
    case ESP_MATTER_VAL_TYPE_INT32: *out = v->val.i32; return 1;
    case ESP_MATTER_VAL_TYPE_UINT32:
    case ESP_MATTER_VAL_TYPE_BITMAP32: *out = v->val.u32; return 1;
    case ESP_MATTER_VAL_TYPE_INT64: *out = (double)v->val.i64; return 1;
    case ESP_MATTER_VAL_TYPE_UINT64: *out = (double)v->val.u64; return 1;
    default: return 0; /* strings / arrays are not exposed to JS */
    }
}

static bool double_to_val(esp_matter_attr_val_t *v, double d)
{
    double r = nearbyint(d);
    switch (v->type & ~ESP_MATTER_VAL_NULLABLE_BASE) {
    case ESP_MATTER_VAL_TYPE_BOOLEAN: v->val.b = d != 0; return true;
    case ESP_MATTER_VAL_TYPE_FLOAT: v->val.f = (float)d; return true;
    case ESP_MATTER_VAL_TYPE_INT8: v->val.i8 = (int8_t)r; return true;
    case ESP_MATTER_VAL_TYPE_UINT8:
    case ESP_MATTER_VAL_TYPE_ENUM8:
    case ESP_MATTER_VAL_TYPE_BITMAP8: v->val.u8 = (uint8_t)r; return true;
    case ESP_MATTER_VAL_TYPE_INT16: v->val.i16 = (int16_t)r; return true;
    case ESP_MATTER_VAL_TYPE_UINT16:
    case ESP_MATTER_VAL_TYPE_ENUM16:
    case ESP_MATTER_VAL_TYPE_BITMAP16: v->val.u16 = (uint16_t)r; return true;
    case ESP_MATTER_VAL_TYPE_INT32: v->val.i32 = (int32_t)r; return true;
    case ESP_MATTER_VAL_TYPE_UINT32:
    case ESP_MATTER_VAL_TYPE_BITMAP32: v->val.u32 = (uint32_t)r; return true;
    case ESP_MATTER_VAL_TYPE_INT64: v->val.i64 = (int64_t)r; return true;
    case ESP_MATTER_VAL_TYPE_UINT64: v->val.u64 = (uint64_t)r; return true;
    default: return false;
    }
}

static bool is_on_off(uint32_t cluster, uint32_t attr)
{
    return cluster == chip::app::Clusters::OnOff::Id && attr == chip::app::Clusters::OnOff::Attributes::OnOff::Id;
}

static bool is_level(uint32_t cluster, uint32_t attr)
{
    using namespace chip::app::Clusters;
    return cluster == LevelControl::Id && attr == LevelControl::Attributes::CurrentLevel::Id;
}

/* s_news_lock held, `value` is in the cache. Only what a route watches: a fade alone would fill the vm queue with 253
 * events. When the queue is full anyway, the values in between are skipped and the latest one is sent when there is space.
 * Returns false when that is still to come. */
static bool publish_attr(uint16_t local, uint32_t cluster, uint32_t attr, double value, uint32_t origin, uint8_t hops)
{
    bool watched = event_bus_watched(local, cluster), sent = false, unsent = false;
    /* While bundles change nothing is watched, but the queue can hold an older value: the new bundle must not end on that */
    bool changing = s_vm_started && !s_vm_ready;
    if (!watched && !changing) return true;
    mf_event_t ev = {};
    ev.source_kind = MF_SRC_MATTER_ATTR;
    ev.source_id = local;
    ev.param = attr;
    ev.cluster_id = cluster;
    ev.origin = origin;
    ev.hops = hops;
    ev.value = value;
    if (watched) sent = event_bus_publish(&ev);
    taskENTER_CRITICAL(&s_cache_mux);
    shadow_t *slot = cache_find(local, cluster, attr);
    if (slot) {
        unsent = slot->unsent = !sent;
        slot->hops = hops;
        slot->origin = origin;
    }
    taskEXIT_CRITICAL(&s_cache_mux);
    if (unsent) s_unsent = true;
    return !unsent;
}

void matter_bridge_publish_unsent(void)
{
    if (!s_unsent) return;
    static uint8_t next; /* the entry after the last one sent, or a fade would keep a relay further back waiting */
    NewsLock news;
    s_unsent = false;
    for (int n = 0; n < CACHE_ENTRIES; n++) {
        uint8_t i = next;
        taskENTER_CRITICAL(&s_cache_mux);
        shadow_t e = s_cache[i];
        s_cache[i].unsent = false;
        taskEXIT_CRITICAL(&s_cache_mux);
        if (e.used && e.unsent && !publish_attr(e.local_ep, e.cluster_id, e.attr_id, e.value, e.origin, e.hops)) return;
        next = (i + 1) % CACHE_ENTRIES;
    }
}

/* ---- esp_matter callbacks ---- */

static esp_err_t attribute_cb(attribute::callback_type_t type, uint16_t endpoint_id, uint32_t cluster_id,
                              uint32_t attribute_id, esp_matter_attr_val_t *val, void *priv_data)
{
    if (type != attribute::POST_UPDATE) return ESP_OK;
    light_link_attribute_changed(endpoint_id, cluster_id, attribute_id); /* also for writes of a JS lambda */
    /* Writes of a JS lambda were already cached + published by matterSet: cache_store() reports no change */
    uint16_t local = local_for_matter(endpoint_id);
    double d;
    uint8_t kind = local ? val_to_double(val, &d) : 0;
    if (!kind) return ESP_OK;
    NewsLock news;
    if (!cache_store(local, cluster_id, attribute_id, d, kind)) return ESP_OK;
    /* Handlers do not run for the attributes that are restored at boot */
    if (s_vm_started) publish_attr(local, cluster_id, attribute_id, d, MF_ORIGIN_MATTER_IM, 0);
    return ESP_OK;
}

static esp_err_t identify_cb(identification::callback_type_t type, uint16_t endpoint_id, uint8_t effect_id,
                             uint8_t effect_variant, void *priv_data)
{
    return ESP_OK;
}

static void app_event_cb(const ChipDeviceEvent *event, intptr_t arg)
{
    if (event->Type == chip::DeviceLayer::DeviceEventType::kCommissioningComplete) {
        ESP_LOGI(TAG, "commissioning complete");
    }
    own_fabric_event(event->Type);
}

/* ---- endpoint lifecycle (matter_task, chip stack locked) ---- */

static uint32_t fnv1a(const char *s, size_t n)
{
    uint32_t h = 2166136261u;
    for (size_t i = 0; i < n; i++) h = (h ^ (uint8_t)s[i]) * 16777619u;
    return h;
}

static uint8_t device_type_version(uint16_t dt)
{
    static const struct {
        uint16_t id;
        uint8_t version;
    } k[] = {
        {0x0100, 4}, {0x0101, 4}, {0x010C, 5}, {0x010D, 5}, {0x0103, 4}, {0x000F, 3}, {0x010A, 5},
        {0x010B, 6}, {0x0302, 3}, {0x0107, 4}, {0x0015, 2}, {0x0106, 4}, {0x0307, 3}, {0x002B, 5},
        {0x0301, 7}, {0x000A, 4}, {0x0202, 7}, {0x0510, 1},
    };
    for (auto &e : k) {
        if (e.id == dt) return e.version;
    }
    return 1;
}

static esp_err_t instantiate(const mf_logic_config_t *cfg)
{
    nvs_handle_t nvs;
    esp_err_t err = nvs_open(EP_NS, NVS_READWRITE, &nvs);
    if (err != ESP_OK) return err;
    nvs_get_u16(nvs, "next_ep", &s_next_ep);
    if (s_next_ep < 2) s_next_ep = 2;

    for (uint16_t i = 0; i < cfg->endpoint_count && s_ep_count < MF_MAX_ENDPOINTS; i++) {
        const mf_endpoint_cfg_t *e = &cfg->endpoints[i];
        char key[12];
        uint32_t h = fnv1a(e->slug, e->slug_len);
        snprintf(key, sizeof(key), "s%08lx", (unsigned long)h);

        bridged_node::config_t bcfg;
        snprintf(bcfg.bridged_device_basic_information.unique_id, sizeof(bcfg.bridged_device_basic_information.unique_id),
                 "mf-%08lx", (unsigned long)h);
        uint8_t flags = ENDPOINT_FLAG_DESTROYABLE | ENDPOINT_FLAG_BRIDGE;
        void *priv = (void *)(uintptr_t)e->local_id;
        uint16_t id = 0xFFFF;
        endpoint_t *ep = NULL;
        if (nvs_get_u16(nvs, key, &id) == ESP_OK) ep = bridged_node::resume(s_node, &bcfg, flags, id, priv);
        if (!ep) ep = bridged_node::create(s_node, &bcfg, flags, priv);
        if (!ep) {
            ESP_LOGE(TAG, "endpoint '%.*s': create failed", e->slug_len, e->slug);
            continue;
        }
        id = endpoint::get_id(ep);
        nvs_set_u16(nvs, key, id);
        if (id + 1 > s_next_ep) s_next_ep = id + 1;

        add_device_type(ep, e->device_type_id, device_type_version(e->device_type_id));
        /* A linked light comes back after a power cut as it was. Other outputs start at their configured level, because
         * no JS handler runs for the restored attributes, so OnOff has to start as off with them. */
        g_mf_restore_on_off = mf_hal_light_linked(e->local_id);
        /* esp_matter saves the default of a linked light (null), which would then outlive its change to a relay */
        key[0] = 'l';
        uint8_t was_linked = 0;
        nvs_get_u8(nvs, key, &was_linked);
        if (was_linked && !g_mf_restore_on_off) {
            using namespace chip::app::Clusters;
            attribute::erase_val_in_nvs(id, OnOff::Id, OnOff::Attributes::StartUpOnOff::Id);
        }
        if (was_linked != g_mf_restore_on_off) nvs_set_u8(nvs, key, g_mf_restore_on_off);
        for (uint8_t c = 0; c < e->cluster_count; c++) mf_core_create_cluster(ep, mf_rd32(e->cluster_ids + 4 * c), nullptr);
        cluster_t *bdbi = cluster::get(ep, chip::app::Clusters::BridgedDeviceBasicInformation::Id);
        if (bdbi && e->name_len) {
            char name[33];
            size_t n = e->name_len < 32 ? e->name_len : 32;
            memcpy(name, e->name, n);
            name[n] = 0;
            cluster::bridged_device_basic_information::attribute::create_node_label(bdbi, name, (uint16_t)n);
        }
        set_parent_endpoint(ep, s_aggregator);
        endpoint::enable(ep);
        s_eps[s_ep_count++] = {e->local_id, id};
        light_link_add(e->local_id, id);
        ESP_LOGI(TAG, "EP%u <- local %u '%.*s' (device type 0x%04x, %u clusters)", id, e->local_id, e->slug_len,
                 e->slug, e->device_type_id, e->cluster_count);
    }
    nvs_set_u16(nvs, "next_ep", s_next_ep);
    nvs_commit(nvs);
    nvs_close(nvs);
    return ESP_OK;
}

/* CHIP stack lock held. Leaves in m->value what the attribute can hold of it. */
static void write_attr(mt_msg_t *m)
{
    esp_matter_attr_val_t val;
    bool ok = attribute::get_val(m->matter_ep, m->cluster_id, m->attr_id, &val) == ESP_OK;
    bool was_on = ok && is_on_off(m->cluster_id, m->attr_id) && val.val.b;
    if (!ok || !double_to_val(&val, m->value)) {
        ESP_LOGW(TAG, "EP%u 0x%04lx/0x%04lx: not a writable numeric attribute", m->matter_ep,
                 (unsigned long)m->cluster_id, (unsigned long)m->attr_id);
        return;
    }
    val_to_double(&val, &m->value);
    if (is_level(m->cluster_id, m->attr_id) && g_mf_move_to_level) {
        g_mf_move_to_level(m->matter_ep, val.val.u8 ? val.val.u8 : 1);
    } else if (is_on_off(m->cluster_id, m->attr_id) && g_mf_set_on_off) {
        /* An off light can be on its way to a level at which a MoveToLevelWithOnOff turns it on */
        if (!val.val.b && !was_on && g_mf_move_to_level) g_mf_move_to_level(m->matter_ep, MF_LEVEL_STAY);
        g_mf_set_on_off(m->matter_ep, val.val.b);
    } else {
        attribute::update(m->matter_ep, m->cluster_id, m->attr_id, &val);
    }
}

static void end_write(mt_msg_t *m)
{
    uint16_t local = local_for_matter(m->matter_ep);
    esp_matter_attr_val_t val;
    double model = m->value;
    if (attribute::get_val(m->matter_ep, m->cluster_id, m->attr_id, &val) == ESP_OK) val_to_double(&val, &model);
    NewsLock news;
    if (!cache_end_write(local, m->cluster_id, m->attr_id, m->value, model)) return;
    /* With the hops of the write: a lambda that keeps writing a value the server refuses then comes to an end */
    publish_attr(local, m->cluster_id, m->attr_id, model, MF_ORIGIN_MATTER_IM, m->hops);
}

/* The OnOff and LevelControl servers do part of a command in a 0 ms timer: turning on passes through MinLevel and then
 * restores the level, turning off ends with OnOff. Nothing may get in between, or the lamp keeps MinLevel or stays on. A
 * timer that is started later also runs later, so a write waits for one round, and longer while OnOff keeps changing, is
 * applied in the next, and is over after one more. */
static void next_round(chip::System::TimerCompleteCallback step, void *m)
{
    chip::System::Layer &layer = chip::DeviceLayer::SystemLayer();
    if (layer.StartTimer(chip::System::Clock::kZero, step, m) != CHIP_NO_ERROR) step(&layer, m);
}

static void end_step(chip::System::Layer *, void *m)
{
    end_write(static_cast<mt_msg_t *>(m));
    xSemaphoreGive(s_applied);
}

static bool light_is_on(uint16_t matter_ep)
{
    using namespace chip::app::Clusters::OnOff;
    esp_matter_attr_val_t val;
    return attribute::get_val(matter_ep, Id, Attributes::OnOff::Id, &val) == ESP_OK && val.val.b;
}

static void write_step(chip::System::Layer *, void *arg)
{
    mt_msg_t *m = static_cast<mt_msg_t *>(arg);
    bool on = light_is_on(m->matter_ep);
    if (on != m->was_on) {
        m->was_on = on;
        next_round(write_step, m);
        return;
    }
    write_attr(m);
    next_round(end_step, m);
}

static void wait_step(chip::System::Layer *, void *arg)
{
    mt_msg_t *m = static_cast<mt_msg_t *>(arg);
    m->was_on = light_is_on(m->matter_ep);
    next_round(write_step, m);
}

static void apply_attr(mt_msg_t *m)
{
    {
        lock::ScopedChipStackLock lock(portMAX_DELAY);
        if (!g_mf_move_to_level || (!is_level(m->cluster_id, m->attr_id) && !is_on_off(m->cluster_id, m->attr_id))) {
            write_attr(m);
            end_write(m);
            return;
        }
        next_round(wait_step, m);
    }
    xSemaphoreTake(s_applied, portMAX_DELAY);
}

static void matter_task(void *)
{
    mt_msg_t m;
    for (;;) {
        if (xQueueReceive(s_mt_queue, &m, portMAX_DELAY) != pdTRUE) continue;
        if (m.type == MT_APPLY) {
            apply_attr(&m);
        } else if (m.type == MT_INSTANTIATE) {
            lock::ScopedChipStackLock lock(portMAX_DELAY);
            *m.result = instantiate(m.cfg);
            xSemaphoreGive(m.done);
        }
    }
}

/* ---- host ops for mf_vm (called on vm_task) ---- */

static int host_matter_get(uint16_t local, uint32_t cluster, uint32_t attr, double *value);

static bool host_matter_set(uint16_t local, uint32_t cluster, uint32_t attr, double value, uint32_t origin, uint8_t hops)
{
    uint16_t matter = matter_for_local(local);
    if (matter == 0xFFFF) return false;
    double prev;
    uint8_t kind = (uint8_t)host_matter_get(local, cluster, attr, &prev); /* shadow cache, else the data model */
    if (!kind) return false;
    /* Value diffing: a write that changes nothing is dropped. But setting a level, or off, also ends a running Matter
     * transition, even at the current value. Not from a lambda that reacts to a change: it would stop the very transition
     * that woke it. */
    bool repeat = g_mf_move_to_level && !event_bus_in_attr_event() &&
                  (is_level(cluster, attr) || (is_on_off(cluster, attr) && value == 0));
    if (!repeat && prev == value) return true;
    /* The end of a chain: its last handlers still run, so an output never misses a value, but they cannot go on */
    if (hops >= MF_EVENT_MAX_HOPS) {
        ESP_LOGW(TAG, "a write of a lambda was refused after %u hops (echo loop?)", hops);
        return false;
    }
    /* Space first: vm_task is the only sender, so the write that begins below cannot fail any more */
    for (TickType_t waited = 0; !uxQueueSpacesAvailable(s_mt_queue); waited++) {
        if (waited == pdMS_TO_TICKS(20)) {
            ESP_LOGW(TAG, "matter queue full: a write of a lambda was dropped");
            return false;
        }
        vTaskDelay(1);
    }
    {
        NewsLock news;
        if (!cache_begin_write(local, cluster, attr, value, kind, repeat, &prev)) return true;
        /* Before matter_task sees the write: its end can publish what became of it */
        if (prev != value) publish_attr(local, cluster, attr, value, origin, hops + 1);
    }
    mt_msg_t m = {};
    m.type = MT_APPLY;
    m.hops = hops + 1;
    m.matter_ep = matter;
    m.cluster_id = cluster;
    m.attr_id = attr;
    m.value = value;
    xQueueSend(s_mt_queue, &m, portMAX_DELAY);
    return true;
}

static int host_matter_get(uint16_t local, uint32_t cluster, uint32_t attr, double *value)
{
    uint8_t kind = cache_load(local, cluster, attr, value);
    if (kind) return kind;
    uint16_t matter = matter_for_local(local);
    if (matter == 0xFFFF) return 0;
    esp_matter_attr_val_t val;
    lock::ScopedChipStackLock lock(portMAX_DELAY);
    if (attribute::get_val(matter, cluster, attr, &val) != ESP_OK) return 0;
    kind = val_to_double(&val, value);
    if (kind) cache_store(local, cluster, attr, *value, kind);
    return kind;
}

/* Common cluster commands, expressed as attribute writes with the lambda's origin */
static bool host_matter_invoke(uint16_t local, uint32_t cluster, uint32_t cmd, double arg, uint32_t origin, uint8_t hops)
{
    using namespace chip::app::Clusters;
    double cur = 0;
    switch (cluster) {
    case OnOff::Id:
        if (cmd == 0 || cmd == 1) return host_matter_set(local, cluster, 0x0000, cmd, origin, hops);
        if (cmd == 2) {
            host_matter_get(local, cluster, 0x0000, &cur);
            return host_matter_set(local, cluster, 0x0000, cur ? 0 : 1, origin, hops);
        }
        break;
    case LevelControl::Id:
        if (cmd == 0) return host_matter_set(local, cluster, 0x0000, arg, origin, hops);
        if (cmd == 4) { /* on first: turning on restores the old level, or OnLevel */
            if (!host_matter_get(local, OnOff::Id, 0x0000, &cur)) /* an endpoint without OnOff */
                return host_matter_set(local, cluster, 0x0000, arg, origin, hops);
            bool ok = host_matter_set(local, OnOff::Id, 0x0000, arg > 0 ? 1 : 0, origin, hops);
            return arg > 0 ? ok && host_matter_set(local, cluster, 0x0000, arg, origin, hops) : ok;
        }
        break;
    case WindowCovering::Id: /* TargetPositionLiftPercent100ths */
        if (cmd == 0) return host_matter_set(local, cluster, 0x000B, 0, origin, hops);
        if (cmd == 1) return host_matter_set(local, cluster, 0x000B, 10000, origin, hops);
        if (cmd == 2) return true;
        if (cmd == 5) return host_matter_set(local, cluster, 0x000B, arg, origin, hops);
        break;
    case DoorLock::Id: /* LockState: 1 locked, 2 unlocked */
        if (cmd == 0 || cmd == 1) return host_matter_set(local, cluster, 0x0000, cmd == 0 ? 1 : 2, origin, hops);
        break;
    case Thermostat::Id: /* SetpointRaiseLower(heat): amount in 0.1 °C steps */
        if (cmd == 0 && host_matter_get(local, cluster, 0x0012, &cur))
            return host_matter_set(local, cluster, 0x0012, cur + arg * 10, origin, hops);
        break;
    case ColorControl::Id: /* MoveToColorTemperature */
        if (cmd == 0x0A) return host_matter_set(local, cluster, 0x0007, arg, origin, hops);
        break;
    default: break;
    }
    ESP_LOGW(TAG, "matterInvoke 0x%04lx/0x%02lx is not supported", (unsigned long)cluster, (unsigned long)cmd);
    return false;
}

static const mf_vm_host_ops_t s_host_ops = {
    .matter_set = host_matter_set,
    .matter_get = host_matter_get,
    .matter_invoke = host_matter_invoke,
};

const mf_vm_host_ops_t *matter_bridge_host_ops(void)
{
    return &s_host_ops;
}

/* ---- public API ---- */

esp_err_t matter_bridge_init(void)
{
    /* SetConfigurationMgr() + CommissionableDataProvider + OTA requestor: before node::create() and esp_matter::start() */
    /* vm_task (prio 4) starts before matter_bridge_start() and may call matter_bridge_instantiate() at once */
    static StaticQueue_t q;
    static uint8_t storage[MT_QUEUE_LEN * sizeof(mt_msg_t)];
    if (!s_mt_queue) s_mt_queue = xQueueCreateStatic(MT_QUEUE_LEN, sizeof(mt_msg_t), storage, &q);
    static StaticSemaphore_t applied, news;
    if (!s_applied) s_applied = xSemaphoreCreateBinaryStatic(&applied);
    if (!s_news_lock) s_news_lock = xSemaphoreCreateMutexStatic(&news);

    esp_err_t err = mf_commissioning_init();
    if (err != ESP_OK) ESP_LOGE(TAG, "Matter commissioning init: %s", esp_err_to_name(err));
    err = mf_matter_ota_init();
    if (err != ESP_OK) ESP_LOGE(TAG, "Matter OTA glue: %s", esp_err_to_name(err));

    node::config_t node_config;
    s_node = node::create(&node_config, attribute_cb, identify_cb);
    if (!s_node) return ESP_FAIL;
    aggregator::config_t agg;
    s_aggregator = aggregator::create(s_node, &agg, ENDPOINT_FLAG_NONE, nullptr);
    if (!s_aggregator) return ESP_FAIL;
    ESP_LOGI(TAG, "bridge: aggregator on EP%u", endpoint::get_id(s_aggregator));

#if CHIP_DEVICE_CONFIG_ENABLE_THREAD
    esp_openthread_platform_config_t ot_config = {
        .radio_config = {.radio_mode = RADIO_MODE_NATIVE},
        .host_config = {.host_connection_mode = HOST_CONNECTION_MODE_NONE},
        .port_config = {.storage_partition_name = "nvs", .netif_queue_size = 10, .task_queue_size = 10},
    };
    set_openthread_platform_config(&ot_config);
#endif
    return ESP_OK;
}

esp_err_t matter_bridge_start(void)
{
    esp_err_t err = esp_matter::start(app_event_cb);
    if (err != ESP_OK) return err;
    mf_commissioning_print_codes();
    own_fabric_start();
    return xTaskCreate(matter_task, "matter_task", 4096, nullptr, 5, nullptr) == pdPASS ? ESP_OK : ESP_ERR_NO_MEM;
}

esp_err_t matter_bridge_instantiate(const mf_logic_config_t *cfg)
{
    if (!s_mt_queue) return ESP_ERR_INVALID_STATE;
    esp_err_t result = ESP_FAIL;
    mt_msg_t m = {};
    m.type = MT_INSTANTIATE;
    m.cfg = cfg;
    m.done = xSemaphoreCreateBinary();
    m.result = &result;
    if (!m.done) return ESP_ERR_NO_MEM;
    if (xQueueSend(s_mt_queue, &m, portMAX_DELAY) == pdTRUE) xSemaphoreTake(m.done, portMAX_DELAY);
    vSemaphoreDelete(m.done);
    return result;
}

bool matter_bridge_has_endpoints(void)
{
    return s_ep_count > 0;
}

uint16_t matter_bridge_endpoint_count(void)
{
    return s_ep_count;
}

void matter_bridge_set_vm_ready(bool ready)
{
    if (ready) s_vm_started = true;
    s_vm_ready = ready;
    if (ready) matter_bridge_publish_unsent();
}
