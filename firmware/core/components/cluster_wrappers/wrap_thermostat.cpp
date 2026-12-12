/* thermostat 0x0201 (default: Heating + Cooling) */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_thermostat(void *endpoint, void *config)
{
    thermostat::config_t def;
    def.control_sequence_of_operation = 4; /* CoolingAndHeating */
    def.feature_flags = thermostat::feature::heating::get_id() | thermostat::feature::cooling::get_id();
    auto *cfg = config ? static_cast<thermostat::config_t *>(config) : &def;
    return thermostat::create(static_cast<endpoint_t *>(endpoint), cfg, CLUSTER_FLAG_SERVER);
}
