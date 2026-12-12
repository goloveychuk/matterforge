/*
 * Link-time cluster selection (DESIGN.md §2.1).
 *
 * crates/mf-linker emits device_manifest.o defining g_device_clusters[] / g_device_cluster_count, whose create_fn
 * entries point at the wrap_* symbols below. Each wrapper lives in its own object inside libcluster_wrappers.a,
 * so the linker only pulls (and --gc-sections only keeps) the esp_matter cluster code a device actually uses.
 * core_dispatch.cpp provides weak empty defaults so the Core firmware also links without a manifest.
 */
#pragma once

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

/* ---- core_dispatch.cpp ---- */

uint32_t mf_core_cluster_count(void);
const mf_cluster_reg_t *mf_core_cluster_at(uint32_t index);
/* Linked registration for a Matter cluster ID, or NULL when device_manifest.o did not select it. */
const mf_cluster_reg_t *mf_core_find_cluster(uint32_t cluster_id);
/* Creates `cluster_id` on `endpoint` through the linked wrapper; NULL when not linked or creation failed. */
void *mf_core_create_cluster(void *endpoint, uint32_t cluster_id, void *config);

#ifdef __cplusplus
}
#endif
