/* electrical_power_measurement 0x0090 (default: AlternatingCurrent) */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_elec_power(void *endpoint, void *config)
{
    electrical_power_measurement::config_t def;
    def.feature_flags = electrical_power_measurement::feature::alternating_current::get_id();
    auto *cfg = config ? static_cast<electrical_power_measurement::config_t *>(config) : &def;
    return electrical_power_measurement::create(static_cast<endpoint_t *>(endpoint), cfg, CLUSTER_FLAG_SERVER);
}
