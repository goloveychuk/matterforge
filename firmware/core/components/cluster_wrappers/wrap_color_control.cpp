/* color_control 0x0300 (default: ColorTemperature + XY features) */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_color_control(void *endpoint, void *config)
{
    color_control::config_t def;
    cluster_t *cluster = color_control::create(static_cast<endpoint_t *>(endpoint),
                                               config ? static_cast<color_control::config_t *>(config) : &def,
                                               CLUSTER_FLAG_SERVER);
    if (cluster && !config) {
        color_control::feature::color_temperature::config_t ct;
        color_control::feature::color_temperature::add(cluster, &ct);
        color_control::feature::xy::config_t xy;
        color_control::feature::xy::add(cluster, &xy);
    }
    return cluster;
}
