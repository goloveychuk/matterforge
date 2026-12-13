/* VM lifecycle: static arena, bytecode relocation/loading, watchdog-guarded dispatch, timers. */
#include <stdio.h>
#include <string.h>

#include "esp_heap_caps.h"
#include "esp_log.h"
#include "esp_random.h"
#include "esp_timer.h"

#include "mf_abi.h"
#include "mf_vm_priv.h"

static const char *TAG = "mf_vm";

/* MF_MQJS_BC_VERSION (logic_loader) must match: JS_BYTECODE_VERSION_32 | ((JSW & 8) << 12) on 32-bit targets */
#define MQJS_BC_VERSION_32 0x0001u

extern const JSSTDLibraryDef js_stdlib;

static uint8_t JS_ARENA[MF_VM_ARENA_SIZE] __attribute__((aligned(8)));
#if CONFIG_MF_VM_BC_STATIC
static uint8_t JS_BC_BUF[MF_VM_BC_MAX_SIZE] __attribute__((aligned(8)));
#else
/* Relocated bytecode copy: kept across mf_vm_unload() and only reallocated when a bigger bundle arrives, so reloads
 * and rollbacks to an equal or smaller bundle never touch the allocator (and cannot fail on fragmentation) */
static uint8_t *s_bc;
static size_t s_bc_cap;
#endif

mf_vm_timer_t g_mf_timers[MF_VM_MAX_TIMERS];
const mf_vm_host_ops_t *g_mf_host_ops;

static JSContext *s_ctx;
static int64_t s_deadline_us;
static bool s_interrupted;
static uint32_t s_watchdog_trips;
static uint16_t s_handler;
static uint8_t s_hops;
static uint8_t s_dispatch_hops;
static char s_last_error[160];

/* log sink state */
static char s_line[160];
static size_t s_line_len;
static bool s_capture_error;
static size_t s_error_len;

void mf_vm_set_host_ops(const mf_vm_host_ops_t *ops)
{
    g_mf_host_ops = ops;
}

uint32_t mf_vm_current_origin(void)
{
    return MF_ORIGIN_JS_LAMBDA_BASE + s_handler;
}

uint8_t mf_vm_current_hops(void)
{
    return s_hops;
}

void mf_vm_set_event_hops(uint8_t hops)
{
    s_dispatch_hops = hops;
}

static void flush_line(void)
{
    if (!s_line_len) return;
    ESP_LOGI("js", "%.*s", (int)s_line_len, s_line);
    s_line_len = 0;
}

void mf_vm_log_write(void *opaque, const void *buf, size_t len)
{
    const char *p = buf;
    for (size_t i = 0; i < len; i++) {
        if (s_capture_error) {
            if (s_error_len + 1 < sizeof(s_last_error) && p[i] != '\n') s_last_error[s_error_len++] = p[i];
            s_last_error[s_error_len] = 0;
            continue;
        }
        if (p[i] == '\n' || s_line_len == sizeof(s_line)) flush_line();
        if (p[i] != '\n') s_line[s_line_len++] = p[i];
    }
}

static int interrupt_cb(JSContext *ctx, void *opaque)
{
    if (esp_timer_get_time() <= s_deadline_us) return 0;
    s_interrupted = true;
    return 1;
}

static void arm(uint32_t budget_ms)
{
    s_interrupted = false;
    s_deadline_us = esp_timer_get_time() + (int64_t)budget_ms * 1000;
}

/* Records the pending exception into s_last_error; returns the mf_vm_result_t for it. */
static mf_vm_result_t take_exception(const char *where)
{
    JSValue exc = JS_GetException(s_ctx);
    flush_line();
    s_capture_error = true;
    s_error_len = 0;
    s_last_error[0] = 0;
    JS_PrintValueF(s_ctx, exc, JS_DUMP_LONG);
    s_capture_error = false;
    if (s_interrupted) {
        s_watchdog_trips++;
        ESP_LOGE(TAG, "%s: watchdog (> %d ms) trip #%u", where, MF_VM_SLICE_MS, (unsigned)s_watchdog_trips);
        return MF_VM_WATCHDOG;
    }
    ESP_LOGE(TAG, "%s: uncaught %s", where, s_last_error);
    return MF_VM_EXCEPTION;
}

static void set_error(const char *msg)
{
    strlcpy(s_last_error, msg, sizeof(s_last_error));
    ESP_LOGE(TAG, "%s", msg);
}

/* Buffer of at least `len` bytes for the relocated bytecode; only called while no JS context is alive. */
static uint8_t *bc_reserve(size_t len)
{
#if CONFIG_MF_VM_BC_STATIC
    return JS_BC_BUF;
#else
    if (len <= s_bc_cap) return s_bc;
    heap_caps_free(s_bc);
    s_bc = heap_caps_aligned_alloc(8, len, MALLOC_CAP_INTERNAL | MALLOC_CAP_8BIT);
    s_bc_cap = s_bc ? len : 0;
    return s_bc;
#endif
}

void mf_vm_unload(void)
{
    if (s_ctx) {
        flush_line();
        JS_FreeContext(s_ctx);
        s_ctx = NULL;
    }
    memset(g_mf_timers, 0, sizeof(g_mf_timers));
}

bool mf_vm_loaded(void)
{
    return s_ctx != NULL;
}

/* Calls globalThis[name](args...) with the current deadline; JS_UNDEFINED when it is not a function. */
static mf_vm_result_t call_global(const char *name, int argc, const double *argv, const char *where)
{
    JSValue global = JS_GetGlobalObject(s_ctx);
    JSValue fn = JS_GetPropertyStr(s_ctx, global, name);
    if (!JS_IsFunction(s_ctx, fn)) return MF_VM_NOT_READY;
    if (JS_StackCheck(s_ctx, argc + 2)) return take_exception(where);
    /* JS_NewFloat64 may allocate (and move the heap): each value goes onto the VM stack (a GC root) right away */
    for (int i = argc - 1; i >= 0; i--) JS_PushArg(s_ctx, JS_NewFloat64(s_ctx, argv[i]));
    fn = JS_GetPropertyStr(s_ctx, JS_GetGlobalObject(s_ctx), name);
    JS_PushArg(s_ctx, fn);
    JS_PushArg(s_ctx, JS_UNDEFINED);
    JSValue ret = JS_Call(s_ctx, argc);
    if (JS_IsException(ret)) return take_exception(where);
    return MF_VM_OK;
}

esp_err_t mf_vm_load_bytecode(const uint8_t *bc, size_t len)
{
    mf_vm_unload();
    s_last_error[0] = 0;
    if (!bc || len < sizeof(JSBytecodeHeader) || !JS_IsBytecode(bc, len)) {
        set_error("not mquickjs bytecode");
        return ESP_ERR_INVALID_ARG;
    }
    if (len > MF_VM_BC_MAX_SIZE) {
        snprintf(s_last_error, sizeof(s_last_error), "bytecode (%u B) larger than this firmware's %u B VM limit",
                 (unsigned)len, (unsigned)MF_VM_BC_MAX_SIZE);
        ESP_LOGE(TAG, "%s", s_last_error);
        return ESP_ERR_INVALID_SIZE;
    }
    const JSBytecodeHeader *hdr = (const JSBytecodeHeader *)bc;
    if (hdr->version != MQJS_BC_VERSION_32) {
        set_error("bytecode version mismatch (expected 32-bit mquickjs bytecode)");
        return ESP_ERR_INVALID_VERSION;
    }
    uint8_t *buf = bc_reserve(len);
    if (!buf) {
        snprintf(s_last_error, sizeof(s_last_error), "no %u B contiguous heap block for the bytecode (largest %u B)",
                 (unsigned)len, (unsigned)heap_caps_get_largest_free_block(MALLOC_CAP_INTERNAL | MALLOC_CAP_8BIT));
        ESP_LOGE(TAG, "%s", s_last_error);
        return ESP_ERR_NO_MEM;
    }
    memcpy(buf, bc, len);

    s_ctx = JS_NewContext(JS_ARENA, sizeof(JS_ARENA), &js_stdlib);
    if (!s_ctx) {
        set_error("JS_NewContext failed");
        return ESP_ERR_NO_MEM;
    }
    JS_SetLogFunc(s_ctx, mf_vm_log_write);
    JS_SetInterruptHandler(s_ctx, interrupt_cb);
    JS_SetRandomSeed(s_ctx, ((uint64_t)esp_random() << 32) | esp_random());

    if (JS_RelocateBytecode(s_ctx, buf, len) != 0) {
        set_error("JS_RelocateBytecode failed (stdlib/atom mismatch?)");
        mf_vm_unload();
        return ESP_ERR_INVALID_STATE;
    }
    s_handler = MF_VM_TIMER_HANDLER;
    s_hops = 0;
    arm(MF_VM_INIT_MS);
    JSValue main_fn = JS_LoadBytecode(s_ctx, buf);
    mf_vm_result_t r = JS_IsException(main_fn) ? take_exception("load") : MF_VM_OK;
    if (r == MF_VM_OK) {
        JSValue v = JS_Run(s_ctx, main_fn);
        if (JS_IsException(v)) r = take_exception("top level");
    }
    if (r == MF_VM_OK) {
        arm(MF_VM_INIT_MS);
        r = call_global("__mf_init", 0, NULL, "__mf_init");
        if (r == MF_VM_NOT_READY) r = MF_VM_OK; /* bundles without drivers may omit __mf_init */
    }
    if (r != MF_VM_OK) {
        mf_vm_unload();
        return r == MF_VM_WATCHDOG ? ESP_ERR_TIMEOUT : ESP_FAIL;
    }
    ESP_LOGI(TAG, "bundle running: %u B bytecode, %u B arena", (unsigned)len, (unsigned)sizeof(JS_ARENA));
    return ESP_OK;
}

mf_vm_result_t mf_vm_dispatch(uint16_t handler_id, double arg)
{
    if (!s_ctx) return MF_VM_NOT_READY;
    s_handler = handler_id;
    s_hops = s_dispatch_hops;
    double argv[2] = {handler_id, arg};
    arm(MF_VM_SLICE_MS);
    mf_vm_result_t r = call_global("__mf_dispatch", 2, argv, "__mf_dispatch");
    flush_line();
    s_dispatch_hops = 0;
    return r;
}

int64_t mf_vm_timer_next_due_us(void)
{
    int64_t now = esp_timer_get_time(), best = -1;
    for (int i = 0; i < MF_VM_MAX_TIMERS; i++) {
        if (!g_mf_timers[i].active) continue;
        int64_t d = g_mf_timers[i].due_us - now;
        if (d < 0) d = 0;
        if (best < 0 || d < best) best = d;
    }
    return best;
}

void mf_vm_run_due_timers(void)
{
    int64_t now = esp_timer_get_time();
    for (int i = 0; i < MF_VM_MAX_TIMERS; i++) {
        mf_vm_timer_t *t = &g_mf_timers[i];
        if (!t->active || t->due_us > now) continue;
        int32_t id = t->id;
        if (t->periodic) {
            t->due_us += (int64_t)t->period_ms * 1000;
            if (t->due_us < now) t->due_us = now + (int64_t)t->period_ms * 1000; /* do not burst after a stall */
        } else {
            t->active = false;
        }
        mf_vm_set_event_hops(0);
        mf_vm_dispatch(MF_VM_TIMER_HANDLER, id);
        if (!s_ctx) return;
    }
}

uint32_t mf_vm_watchdog_trips(void)
{
    return s_watchdog_trips;
}

void mf_vm_reset_watchdog_trips(void)
{
    s_watchdog_trips = 0;
}

const char *mf_vm_last_error(void)
{
    return s_last_error;
}
