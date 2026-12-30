/* on_off 0x0006 (default: Lighting feature) */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_on_off(void *endpoint, void *config)
{
    on_off::config_t def;
    cluster_t *cluster = on_off::create(static_cast<endpoint_t *>(endpoint),
                                        config ? static_cast<on_off::config_t *>(config) : &def, CLUSTER_FLAG_SERVER);
    if (cluster && !config) {
        on_off::feature::lighting::config_t lighting;
        if (g_mf_restore_on_off) lighting.start_up_on_off = nullable<uint8_t>();
        on_off::feature::lighting::add(cluster, &lighting);
    }
    return cluster;
}
