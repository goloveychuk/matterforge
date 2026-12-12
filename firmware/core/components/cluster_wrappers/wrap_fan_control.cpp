/* fan_control 0x0202 */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_fan_control(void *endpoint, void *config)
{
    fan_control::config_t def;
    auto *cfg = config ? static_cast<fan_control::config_t *>(config) : &def;
    return fan_control::create(static_cast<endpoint_t *>(endpoint), cfg, CLUSTER_FLAG_SERVER);
}
