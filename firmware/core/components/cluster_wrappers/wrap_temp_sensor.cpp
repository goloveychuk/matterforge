/* temperature_measurement 0x0402 */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_temp_sensor(void *endpoint, void *config)
{
    temperature_measurement::config_t def;
    auto *cfg = config ? static_cast<temperature_measurement::config_t *>(config) : &def;
    return temperature_measurement::create(static_cast<endpoint_t *>(endpoint), cfg, CLUSTER_FLAG_SERVER);
}
