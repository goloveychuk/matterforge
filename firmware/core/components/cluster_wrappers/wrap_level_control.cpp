/* level_control 0x0008 (default: OnOff + Lighting features) */
#include <app-common/zap-generated/attributes/Accessors.h>
#include <app/clusters/level-control/level-control.h>
#include <app/reporting/reporting.h>
#include <esp_matter.h>

#include "mf_cluster_wrappers.h"

using namespace esp_matter;
using namespace esp_matter::cluster;

static void report_level(chip::System::Layer *, void *matter_ep)
{
    using namespace chip::app::Clusters::LevelControl;
    MatterReportingAttributeChangeCallback(static_cast<uint16_t>(reinterpret_cast<uintptr_t>(matter_ep)), Id,
                                           Attributes::CurrentLevel::Id);
}

/* MoveToLevel cancels the running transition first and, when it is at its target already, starts no new one */
static void move_to_level(uint16_t matter_ep, uint8_t level)
{
    using namespace chip::app::Clusters::LevelControl;
    chip::app::DataModel::Nullable<uint8_t> current;
    if (Attributes::CurrentLevel::Get(matter_ep, current) != chip::Protocols::InteractionModel::Status::Success ||
        current.IsNull()) {
        return;
    }
    if (level == MF_LEVEL_STAY || level == current.Value()) {
        level = current.Value();
        uint16_t remaining = 0;
        Attributes::RemainingTime::Get(matter_ep, &remaining);
        if (remaining) { /* a running transition reports its level only now and then: tell controllers where it ended */
            Attributes::RemainingTime::Set(matter_ep, 0);
            MatterReportingAttributeChangeCallback(matter_ep, Id, Attributes::CurrentLevel::Id);
        }
    }
    Commands::MoveToLevel::DecodableType cmd;
    cmd.level = level < 254 ? level : 254;
    cmd.transitionTime.SetNonNull(static_cast<uint16_t>(0));
    cmd.optionsMask.Set(OptionsBitmap::kExecuteIfOff);
    cmd.optionsOverride.Set(OptionsBitmap::kExecuteIfOff);
    LevelControlServer::MoveToLevel(matter_ep, cmd);
    /* The level changes in a 0 ms timer. The server does not report it when it equals the last level it reported itself,
     * which after a Matter Off is MinLevel, not the level controllers see. */
    if (level != current.Value()) {
        chip::DeviceLayer::SystemLayer().StartTimer(chip::System::Clock::kZero, report_level,
                                                    reinterpret_cast<void *>(static_cast<uintptr_t>(matter_ep)));
    }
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
    g_mf_move_to_level = move_to_level;
    return cluster;
}
