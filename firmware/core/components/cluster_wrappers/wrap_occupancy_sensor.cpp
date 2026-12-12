/* occupancy_sensing 0x0406 (default: PIR feature) */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_occupancy_sensor(void *endpoint, void *config)
{
    occupancy_sensing::config_t def;
    def.occupancy_sensor_type = 0;        /* PIR */
    def.occupancy_sensor_type_bitmap = 1; /* PIR */
    def.feature_flags = occupancy_sensing::feature::passive_infrared::get_id();
    auto *cfg = config ? static_cast<occupancy_sensing::config_t *>(config) : &def;
    return occupancy_sensing::create(static_cast<endpoint_t *>(endpoint), cfg, CLUSTER_FLAG_SERVER);
}
