/* switch_cluster 0x003B (default: MomentarySwitch) */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_switch(void *endpoint, void *config)
{
    switch_cluster::config_t def;
    def.feature_flags = switch_cluster::feature::momentary_switch::get_id();
    auto *cfg = config ? static_cast<switch_cluster::config_t *>(config) : &def;
    return switch_cluster::create(static_cast<endpoint_t *>(endpoint), cfg, CLUSTER_FLAG_SERVER);
}
