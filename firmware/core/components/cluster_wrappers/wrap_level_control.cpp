/* level_control 0x0008 (default: OnOff + Lighting features) */
#include <app-common/zap-generated/attributes/Accessors.h>
#include <app/clusters/level-control/level-control.h>
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

/* MoveToLevel cancels the running transition first and, being at its target already, starts no new one */
static void stop_transition(uint16_t matter_ep)
{
    using namespace chip::app::Clusters::LevelControl;
    chip::app::DataModel::Nullable<uint8_t> level;
    if (Attributes::CurrentLevel::Get(matter_ep, level) != chip::Protocols::InteractionModel::Status::Success ||
        level.IsNull()) {
        return;
    }
    Commands::MoveToLevel::DecodableType cmd;
    cmd.level = level.Value();
    cmd.transitionTime.SetNonNull(static_cast<uint16_t>(0));
    cmd.optionsMask.Set(OptionsBitmap::kExecuteIfOff);
    cmd.optionsOverride.Set(OptionsBitmap::kExecuteIfOff);
    LevelControlServer::MoveToLevel(matter_ep, cmd);
}

extern "C" void *wrap_level_control(void *endpoint, void *config)
{
    level_control::config_t def;
    def.current_level = 254; /* a light that was never dimmed turns on at full brightness, not at MinLevel */
    cluster_t *cluster = level_control::create(static_cast<endpoint_t *>(endpoint),
                                               config ? static_cast<level_control::config_t *>(config) : &def,
                                               CLUSTER_FLAG_SERVER);
    if (cluster && !config) {
        level_control::feature::on_off::add(cluster);
        level_control::feature::lighting::config_t lighting;
        /* null: CurrentLevel survives a restart. esp_matter's default, 0, sets it to MinLevel at every boot. */
        lighting.start_up_current_level = nullable<uint8_t>();
        level_control::feature::lighting::add(cluster, &lighting);
    }
    /* A fade changes CurrentLevel up to 254 times: write it to NVS at most every 3 s, not at every step */
    using chip::app::Clusters::LevelControl::Attributes::CurrentLevel::Id;
    if (cluster) attribute::set_deferred_persistence(attribute::get(cluster, Id));
    g_mf_stop_level_transition = stop_transition;
    return cluster;
}
