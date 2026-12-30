/*
 * When a linked light output may follow its Matter attributes, and at what brightness. Plain C with no ESP-IDF
 * dependency, so firmware/core/test/host covers it on the build machine; light_link.cpp connects it to CHIP and the HAL.
 *
 * Turning on is not one attribute change: the On command sets OnOff with the old CurrentLevel, then CurrentLevel =
 * MinLevel, and only a timer moves it to the final level. The output therefore waits MF_LIGHT_SETTLE_MS after OnOff went
 * from off to on and then takes the values of that moment. Everything else applies at once.
 */
#pragma once

#include <stdbool.h>
#include <stdint.h>

#define MF_LIGHT_SETTLE_MS 30
#define MF_LIGHT_MAX_LEVEL 254

typedef struct {
    bool on;       /* OnOff at the last step */
    bool settling; /* turned on, and the wait has not ended yet */
} mf_light_t;

typedef enum {
    MF_LIGHT_APPLY = 0, /* write the current brightness to the output */
    MF_LIGHT_SETTLE,    /* (re)start the wait: when it ends, clear `settling` and step again */
    MF_LIGHT_WAIT,      /* the running wait covers this change */
} mf_light_action_t;

/* Call after every change of OnOff or CurrentLevel, and to bring a (re)opened output up to date. */
static inline mf_light_action_t mf_light_step(mf_light_t *l, bool on)
{
    bool turned_on = on && !l->on;
    l->on = on;
    if (turned_on) {
        l->settling = true;
        return MF_LIGHT_SETTLE;
    }
    if (!on) l->settling = false;
    return l->settling ? MF_LIGHT_WAIT : MF_LIGHT_APPLY;
}

/* mf_hal_light_set() brightness: 0 = off, 1..254 -> 258..65535 */
static inline uint32_t mf_light_brightness(bool on, uint8_t level)
{
    if (!on) return 0;
    return level >= MF_LIGHT_MAX_LEVEL ? 65535 : (uint32_t)level * 65535 / MF_LIGHT_MAX_LEVEL;
}
