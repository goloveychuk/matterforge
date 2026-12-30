/*
 * Host unit test of main/light_settle.h: replays the attribute changes that connectedhomeip's On/Off and LevelControl
 * servers make (codegen/on-off-server.cpp, codegen/level-control.cpp) and checks every value the output gets.
 */
#include <stdio.h>
#include <string.h>

#include "light_settle.h"

static int g_failures, g_checks;

/* ---- light_link.cpp in miniature, with a fake clock ---- */

static mf_light_t s_light;
static bool s_on;
static uint8_t s_level;
static int s_now, s_due; /* ms; s_due < 0: no timer */
static struct {
    int ms, level; /* 0 = off, 1..254 */
} s_out[32];
static int s_out_count;

static void follow(void)
{
    switch (mf_light_step(&s_light, s_on)) {
    case MF_LIGHT_SETTLE: s_due = s_now + MF_LIGHT_SETTLE_MS; break;
    case MF_LIGHT_WAIT: break;
    case MF_LIGHT_APPLY: {
        int level = (int)((mf_light_brightness(s_on, s_level) * 254 + 65534) / 65535);
        if (s_out_count && s_out[s_out_count - 1].level == level) break; /* the output does not change */
        s_out[s_out_count].ms = s_now;
        s_out[s_out_count++].level = level;
    }
    }
}

static void at(int ms)
{
    if (s_due >= 0 && s_due <= ms) {
        s_now = s_due;
        s_due = -1;
        s_light.settling = false;
        follow();
    }
    s_now = ms;
}

static void on_off(bool on)
{
    if (s_on == on) return; /* esp_matter reports changes only */
    s_on = on;
    follow();
}

static void level(uint8_t level)
{
    if (s_level == level) return;
    s_level = level;
    follow();
}

static void start(bool on, uint8_t lvl)
{
    memset(&s_light, 0, sizeof(s_light));
    s_on = on, s_level = lvl, s_now = 0, s_due = -1, s_out_count = 0;
    follow(); /* light_link_sync() at boot */
    at(100);
}

static void expect(const char *what, int line, int n, const int (*want)[2])
{
    bool ok = n == s_out_count;
    for (int i = 0; ok && i < n; i++) ok = want[i][0] == s_out[i].ms && want[i][1] == s_out[i].level;
    g_checks++;
    if (ok) return;
    g_failures++;
    fprintf(stderr, "FAIL line %d: %s: got", line, what);
    for (int i = 0; i < s_out_count; i++) fprintf(stderr, " {%d ms, %d}", s_out[i].ms, s_out[i].level);
    fprintf(stderr, "\n");
}

/* {ms, level} of every change of the output since start() */
#define EXPECT(what, ...)                                                      \
    do {                                                                       \
        const int want[][2] = {__VA_ARGS__};                                   \
        at(100000);                                                            \
        expect(what, __LINE__, (int)(sizeof(want) / sizeof(want[0])), want); \
    } while (0)

int main(void)
{
    start(true, 100);
    EXPECT("boot, restored as on", {30, 100});
    start(false, 100);
    EXPECT("boot, restored as off", {0, 0});

    start(false, 200);
    on_off(true), level(1), at(101), level(200);
    EXPECT("On, stored level 200", {0, 0}, {130, 200});

    start(false, 200);
    on_off(true), level(1), at(120), level(2), at(140), level(3), at(160), level(4);
    EXPECT("On with OnOffTransitionTime: the fade starts at the bottom", {0, 0}, {130, 2}, {140, 3}, {160, 4});

    start(false, 50);
    on_off(true), at(101), level(180);
    EXPECT("MoveToLevelWithOnOff upwards from off", {0, 0}, {130, 180});

    start(false, 254);
    level(80), on_off(true);
    EXPECT("MoveToLevelWithOnOff downwards from off", {0, 0}, {130, 80});

    start(false, 254);
    level(80), at(500), level(90);
    EXPECT("MoveToLevel with ExecuteIfOff while off", {0, 0});

    start(true, 200);
    level(1), on_off(false), level(200);
    EXPECT("Off: the stored level comes back after OnOff", {30, 200}, {100, 1}, {100, 0});

    start(true, 200);
    level(120), at(110), level(121);
    EXPECT("level changes while on apply at once", {30, 200}, {100, 120}, {110, 121});

    start(false, 200);
    on_off(true), level(1), at(101), level(200), at(110), on_off(false), at(120), on_off(true), level(1), at(121),
        level(200);
    EXPECT("on, off, on within the wait: it starts again", {0, 0}, {150, 200});

    start(false, 200);
    on_off(true), at(110), on_off(false);
    EXPECT("on, off within the wait: never lights up", {0, 0});

    start(false, 200);
    on_off(true), at(110), follow(), level(1);
    EXPECT("hot reload within the wait", {0, 0}, {130, 1});
    start(true, 200);
    at(500), s_out_count = 0, follow();
    EXPECT("hot reload while on: no wait", {500, 200});

    mf_light_t l = {0};
    g_checks++;
    if (mf_light_step(&l, true) != MF_LIGHT_SETTLE || mf_light_step(&l, true) != MF_LIGHT_WAIT ||
        mf_light_step(&l, false) != MF_LIGHT_APPLY) {
        g_failures++, fprintf(stderr, "FAIL off within the wait applies at once\n");
    }

    g_checks++;
    bool rising = mf_light_brightness(true, 0) == 0 && mf_light_brightness(false, 254) == 0 &&
                  mf_light_brightness(true, 254) == 65535 && mf_light_brightness(true, 255) == 65535;
    for (int l = 1; l <= 254; l++) rising = rising && mf_light_brightness(true, l) > mf_light_brightness(true, l - 1);
    if (!rising) g_failures++, fprintf(stderr, "FAIL brightness\n");

    printf("light_settle: %d checks, %d failures\n", g_checks, g_failures);
    return g_failures != 0;
}
