/* Reads the link-time cluster manifest (device_manifest.o) and dispatches cluster creation to wrap_* symbols. */
#include <esp_log.h>

#include "mf_cluster_wrappers.h"

static const char *TAG = "mf_clusters";

/* Weak defaults: a standalone Core build has no clusters; device_manifest.o's strong definitions win at link time.
 * (A 1-element array because ISO C++ has no zero-length arrays; the count is what matters.) */
extern "C" {
extern __attribute__((weak)) const mf_cluster_reg_t g_device_clusters[1] = {{0, nullptr, nullptr}};
extern __attribute__((weak)) const uint32_t g_device_cluster_count = 0;
}

bool g_mf_restore_on_off;
void (*g_mf_set_on_off)(uint16_t matter_ep, bool on);
void (*g_mf_move_to_level)(uint16_t matter_ep, uint8_t level);

extern "C" uint32_t mf_core_cluster_count(void)
{
    /* volatile: never let the compiler fold the weak default into the code */
    return *(const volatile uint32_t *)&g_device_cluster_count;
}

extern "C" const mf_cluster_reg_t *mf_core_cluster_at(uint32_t index)
{
    return index < mf_core_cluster_count() ? &g_device_clusters[index] : nullptr;
}

extern "C" const mf_cluster_reg_t *mf_core_find_cluster(uint32_t cluster_id)
{
    uint32_t n = mf_core_cluster_count();
    for (uint32_t i = 0; i < n; i++) {
        if (g_device_clusters[i].cluster_id == cluster_id && g_device_clusters[i].create_fn) return &g_device_clusters[i];
    }
    return nullptr;
}

extern "C" bool mf_core_has_cluster(uint32_t cluster_id)
{
    return mf_core_find_cluster(cluster_id) != nullptr;
}

extern "C" uint32_t mf_core_linked_cluster_mask(void)
{
    uint32_t mask = 0, n = mf_core_cluster_count();
    for (uint32_t i = 0; i < n; i++) {
        int bit = mf_cluster_canonical_bit(g_device_clusters[i].cluster_id);
        if (bit >= 0 && g_device_clusters[i].create_fn) mask |= 1u << bit;
    }
    return mask;
}

extern "C" void *mf_core_create_cluster(void *endpoint, uint32_t cluster_id, void *config)
{
    const mf_cluster_reg_t *reg = mf_core_find_cluster(cluster_id);
    if (!reg) {
        ESP_LOGW(TAG, "cluster 0x%04lx is not linked into this firmware (missing from device_manifest.o)",
                 (unsigned long)cluster_id);
        return nullptr;
    }
    void *cluster = reg->create_fn(endpoint, config);
    if (!cluster) ESP_LOGE(TAG, "%s (0x%04lx): create failed", reg->name ? reg->name : "?", (unsigned long)cluster_id);
    return cluster;
}
