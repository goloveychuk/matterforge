/* relative_humidity_measurement 0x0405 */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_humidity_sensor(void *endpoint, void *config)
{
    relative_humidity_measurement::config_t def;
    auto *cfg = config ? static_cast<relative_humidity_measurement::config_t *>(config) : &def;
    return relative_humidity_measurement::create(static_cast<endpoint_t *>(endpoint), cfg, CLUSTER_FLAG_SERVER);
}
