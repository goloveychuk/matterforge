/*
 * Link-time cluster selection (DESIGN.md §2.1).
 *
 * crates/mf-linker emits device_manifest.o defining g_device_clusters[] / g_device_cluster_count, whose create_fn
 * entries point at the wrap_* symbols below. Each wrapper lives in its own object inside libcluster_wrappers.a,
 * so the linker only pulls (and --gc-sections only keeps) the esp_matter cluster code a device actually uses.
 * core_dispatch.cpp provides weak empty defaults so the Core firmware also links without a manifest.
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "mf_abi.h"

#ifdef __cplusplus
extern "C" {
#endif

/* `endpoint` is an esp_matter::endpoint_t *, `config` an optional esp_matter::cluster::<name>::config_t *
 * (NULL = MatterForge defaults incl. the mandatory features). Returns the esp_matter::cluster_t * or NULL. */
void *wrap_temp_sensor(void *endpoint, void *config);
void *wrap_humidity_sensor(void *endpoint, void *config);
void *wrap_occupancy_sensor(void *endpoint, void *config);
void *wrap_on_off(void *endpoint, void *config);
void *wrap_level_control(void *endpoint, void *config);
void *wrap_color_control(void *endpoint, void *config);
void *wrap_window_covering(void *endpoint, void *config);
void *wrap_fan_control(void *endpoint, void *config);
void *wrap_thermostat(void *endpoint, void *config);
void *wrap_door_lock(void *endpoint, void *config);
void *wrap_elec_power(void *endpoint, void *config);
void *wrap_switch(void *endpoint, void *config);

/* Set before creating the clusters of an endpoint. true: OnOff keeps its value across a power cut (wrap_on_off defaults
 * StartUpOnOff to null). false: it starts as off (esp_matter's default, StartUpOnOff = 0). A StartUpOnOff that a
 * controller has written wins over both. */
extern bool g_mf_restore_on_off;

/* Changes from JS go through the cluster servers, like Matter commands: they end a running transition, keep the servers' own
 * copies right, and restore the level (or OnLevel) when a light turns on. CHIP stack lock held. NULL until an endpoint
 * has the cluster: pointers set by the wrappers, so a device without the cluster does not link its server.
 * g_mf_move_to_level: 1..254, or MF_LEVEL_STAY to only end the transition. */
#define MF_LEVEL_STAY 0
extern void (*g_mf_set_on_off)(uint16_t matter_ep, bool on);
extern void (*g_mf_move_to_level)(uint16_t matter_ep, uint8_t level);

/* ---- Canonical starter-cluster bit order (DESIGN.md §2.1 table order) ----
 * Bit i of a cluster mask (mf_core_linked_cluster_mask(), mf_ota_header_t.fw_cluster_mask) = i-th row. */
#define MF_CANONICAL_CLUSTER_COUNT 12u

static inline int mf_cluster_canonical_bit(uint32_t cluster_id)
{
    switch (cluster_id) {
    case 0x0402: return 0;  /* temperature_measurement */
    case 0x0405: return 1;  /* relative_humidity_measurement */
    case 0x0406: return 2;  /* occupancy_sensing */
    case 0x0006: return 3;  /* on_off */
    case 0x0008: return 4;  /* level_control */
    case 0x0300: return 5;  /* color_control */
    case 0x0102: return 6;  /* window_covering */
    case 0x0202: return 7;  /* fan_control */
    case 0x0201: return 8;  /* thermostat */
    case 0x0101: return 9;  /* door_lock */
    case 0x0090: return 10; /* electrical_power_measurement */
    case 0x003B: return 11; /* switch_cluster */
    default: return -1;
    }
}

/* ---- core_dispatch.cpp ---- */

/* True when `cluster_id` has a linked wrap_* in this firmware's device_manifest.o. */
bool mf_core_has_cluster(uint32_t cluster_id);
/* Bitmask (canonical bit order above) of the starter clusters linked into this firmware. */
uint32_t mf_core_linked_cluster_mask(void);

uint32_t mf_core_cluster_count(void);
const mf_cluster_reg_t *mf_core_cluster_at(uint32_t index);
/* Linked registration for a Matter cluster ID, or NULL when device_manifest.o did not select it. */
const mf_cluster_reg_t *mf_core_find_cluster(uint32_t cluster_id);
/* Creates `cluster_id` on `endpoint` through the linked wrapper; NULL when not linked or creation failed. */
void *mf_core_create_cluster(void *endpoint, uint32_t cluster_id, void *config);

#ifdef __cplusplus
}
#endif
