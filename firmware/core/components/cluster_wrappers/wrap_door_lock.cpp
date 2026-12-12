/* door_lock 0x0101 */
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

/* esp_matter 1.6.1's door_lock cluster function list references this hook but leaves it to the application.
 * It lives here so it is linked exactly when a device selects the door_lock wrapper. */
void emberAfDoorLockClusterInitCallback(chip::EndpointId endpoint) {}

extern "C" void *wrap_door_lock(void *endpoint, void *config)
{
    door_lock::config_t def;
    auto *cfg = config ? static_cast<door_lock::config_t *>(config) : &def;
    return door_lock::create(static_cast<endpoint_t *>(endpoint), cfg, CLUSTER_FLAG_SERVER);
}
