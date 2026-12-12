/* window_covering 0x0102 (default: Lift + PositionAwareLift) */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

extern "C" void *wrap_window_covering(void *endpoint, void *config)
{
    window_covering::config_t def(0);
    def.feature_flags = window_covering::feature::lift::get_id() | window_covering::feature::position_aware_lift::get_id();
    auto *cfg = config ? static_cast<window_covering::config_t *>(config) : &def;
    return window_covering::create(static_cast<endpoint_t *>(endpoint), cfg, CLUSTER_FLAG_SERVER);
}
