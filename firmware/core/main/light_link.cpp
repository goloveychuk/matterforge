/*
 * Linked light outputs (DESIGN.md §2.2): OnOff + CurrentLevel of an endpoint -> mf_hal_light_set(), without the VM.
 *
 * All state is guarded by the CHIP stack lock: attribute changes arrive with it held (CHIP task, or matter_task for a JS
 * lambda), light_link_sync() takes it, and the settle wait is a CHIP timer. That is what makes a fixed wait safe: a busy
 * CHIP task delays LevelControl's 0 ms step to the final level and the end of the wait alike, and CHIP runs due timers in
 * order of expiry. Only if writing OnOff to NVS takes longer than the wait does the step come second, and then both run
 * back to back in the same pass.
 */
#include <app-common/zap-generated/attributes/Accessors.h>
#include <esp_matter.h>

#include "light_settle.h"
#include "mf_core.h"
#include "mf_hal.h"

using namespace chip::app::Clusters;

typedef struct {
    uint16_t local_ep;
    uint16_t matter_ep;
    mf_light_t state;
} light_t;

static light_t s_lights[MF_MAX_ENDPOINTS]; /* every endpoint: a hot reload can link one that was not linked before */
static uint16_t s_count;

static void follow(light_t *l);

static void settled(chip::System::Layer *, void *arg)
{
    light_t *l = static_cast<light_t *>(arg);
    l->state.settling = false;
    follow(l);
}

/* Reads the data model instead of the shadow cache, which JS writes ahead of it and which can evict entries */
static void follow(light_t *l)
{
    if (!mf_hal_light_linked(l->local_ep)) return;
    bool on = false;
    OnOff::Attributes::OnOff::Get(l->matter_ep, &on);
    mf_light_action_t action = mf_light_step(&l->state, on);
    if (action == MF_LIGHT_SETTLE &&
        chip::DeviceLayer::SystemLayer().StartTimer(chip::System::Clock::Milliseconds32(MF_LIGHT_SETTLE_MS), settled,
                                                    l) != CHIP_NO_ERROR) {
        l->state.settling = false; /* no free timer: a wrong level for a moment is better than a dark lamp */
        action = MF_LIGHT_APPLY;
    }
    if (action != MF_LIGHT_APPLY) return;

    uint8_t level = MF_LIGHT_MAX_LEVEL; /* without LevelControl: full */
    chip::app::DataModel::Nullable<uint8_t> current;
    if (on && LevelControl::Attributes::CurrentLevel::Get(l->matter_ep, current) ==
                  chip::Protocols::InteractionModel::Status::Success) {
        level = current.ValueOr(MF_LIGHT_MAX_LEVEL);
    }
    mf_hal_light_set(l->local_ep, mf_light_brightness(on, level));
}

void light_link_add(uint16_t local_ep, uint16_t matter_ep)
{
    if (s_count < MF_MAX_ENDPOINTS) s_lights[s_count++] = {local_ep, matter_ep, {}};
}

void light_link_attribute_changed(uint16_t matter_ep, uint32_t cluster_id, uint32_t attribute_id)
{
    if (!(cluster_id == OnOff::Id && attribute_id == OnOff::Attributes::OnOff::Id) &&
        !(cluster_id == LevelControl::Id && attribute_id == LevelControl::Attributes::CurrentLevel::Id)) {
        return;
    }
    for (uint16_t i = 0; i < s_count; i++) {
        if (s_lights[i].matter_ep == matter_ep) {
            follow(&s_lights[i]);
            return;
        }
    }
}

void light_link_sync(void)
{
    if (!s_count) return; /* a bundle without endpoints can start before the CHIP stack and its lock exist */
    esp_matter::lock::ScopedChipStackLock lock(portMAX_DELAY);
    for (uint16_t i = 0; i < s_count; i++) follow(&s_lights[i]);
}
