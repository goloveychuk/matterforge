/* level_control 0x0008 (default: OnOff + Lighting features) */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_level_control(void *endpoint, void *config)
{
    level_control::config_t def;
    cluster_t *cluster = level_control::create(static_cast<endpoint_t *>(endpoint),
                                               config ? static_cast<level_control::config_t *>(config) : &def,
                                               CLUSTER_FLAG_SERVER);
    if (cluster && !config) {
        level_control::feature::on_off::add(cluster);
        level_control::feature::lighting::config_t lighting;
        level_control::feature::lighting::add(cluster, &lighting);
    }
    return cluster;
}
