/* level_control 0x0008 (default: OnOff + Lighting features) */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_level_control(void *endpoint, void *config)
{
    level_control::config_t def;
    def.current_level = 254; /* a light that was never dimmed turns on at full brightness, not at MinLevel */
    cluster_t *cluster = level_control::create(static_cast<endpoint_t *>(endpoint),
                                               config ? static_cast<level_control::config_t *>(config) : &def,
                                               CLUSTER_FLAG_SERVER);
    if (cluster && !config) {
        level_control::feature::on_off::add(cluster);
        level_control::feature::lighting::config_t lighting;
        /* null: CurrentLevel survives a restart. esp_matter's default, 0, sets it to MinLevel at every boot. */
        lighting.start_up_current_level = nullable<uint8_t>();
        level_control::feature::lighting::add(cluster, &lighting);
    }
    /* A fade changes CurrentLevel up to 254 times: write it to NVS at most every 3 s, not at every step */
    using chip::app::Clusters::LevelControl::Attributes::CurrentLevel::Id;
    if (cluster) attribute::set_deferred_persistence(attribute::get(cluster, Id));
    return cluster;
}
