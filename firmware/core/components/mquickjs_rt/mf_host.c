/*
 * Host functions referenced by the shared stdlib table (shared/mquickjs/mf_stdlib.c -> generated/mf_stdlib_32.h):
 * the 19 globalThis.__mf bindings plus the standard print/Date/performance/gc/load/setTimeout hooks.
 *
 * GC note: mquickjs has a compacting GC, so a JSValue held in a C local is only valid until the next allocation.
 * Strings are therefore copied out before anything else is converted, and typed arrays are filled with small
 * integers (which never allocate).
 */
#include <string.h>
#include <sys/time.h>

#include "esp_log.h"
#include "esp_timer.h"

#include "mf_hal.h"
#include "mf_vm_priv.h"
#include "mquickjs_priv.h"

#define MAX_I2C_BYTES   64
#define MAX_UART_BYTES  256
#define MAX_RMT_PULSES  128
#define MAX_LED_BYTES   (3 * 256)

static uint8_t s_io_buf[MAX_LED_BYTES];
static int32_t s_pulse_buf[MAX_RMT_PULSES];

/* ---------------------------------------------------------------- helpers */

static JSValue throw_esp(JSContext *ctx, const char *what, esp_err_t err)
{
    return JS_ThrowInternalError(ctx, "%s failed: %s", what, esp_err_to_name(err));
}

static int to_int(JSContext *ctx, JSValue v, int *out)
{
    return JS_ToInt32(ctx, out, v);
}

/* Reads up to `max` integer elements of an Array/TypedArray. undefined/null -> 0 elements. */
static int read_ints(JSContext *ctx, JSValue arr, int32_t *out, size_t max, size_t *count)
{
    *count = 0;
    if (JS_IsUndefined(arr) || JS_IsNull(arr)) return 0;
    int len;
    JSValue lv = JS_GetPropertyStr(ctx, arr, "length");
    if (JS_IsException(lv) || to_int(ctx, lv, &len)) return -1;
    if (len < 0 || (size_t)len > max) {
        JS_ThrowRangeError(ctx, "array too long (max %u)", (unsigned)max);
        return -1;
    }
    for (int i = 0; i < len; i++) {
        int v;
        JSValue e = JS_GetPropertyUint32(ctx, arr, i);
        if (JS_IsException(e) || to_int(ctx, e, &v)) return -1;
        out[i] = v;
    }
    *count = (size_t)len;
    return 0;
}

static int read_bytes(JSContext *ctx, JSValue arr, uint8_t *out, size_t max, size_t *count)
{
    *count = 0;
    if (JS_IsUndefined(arr) || JS_IsNull(arr)) return 0;
    int len;
    JSValue lv = JS_GetPropertyStr(ctx, arr, "length");
    if (JS_IsException(lv) || to_int(ctx, lv, &len)) return -1;
    if (len < 0 || (size_t)len > max) {
        JS_ThrowRangeError(ctx, "array too long (max %u)", (unsigned)max);
        return -1;
    }
    for (int i = 0; i < len; i++) {
        int v;
        JSValue e = JS_GetPropertyUint32(ctx, arr, i);
        if (JS_IsException(e) || to_int(ctx, e, &v)) return -1;
        out[i] = (uint8_t)v;
    }
    *count = (size_t)len;
    return 0;
}

static JSValue new_u8array(JSContext *ctx, const uint8_t *data, size_t len)
{
    JSValue n = JS_NewInt32(ctx, (int32_t)len);
    JSValue arr = js_typed_array_constructor(ctx, NULL, 1 | FRAME_CF_CTOR, &n, JS_CLASS_UINT8_ARRAY);
    if (JS_IsException(arr)) return arr;
    for (size_t i = 0; i < len; i++) JS_SetPropertyUint32(ctx, arr, i, JS_NewInt32(ctx, data[i]));
    return arr;
}

/* Copies a JS value converted to string into buf; returns length or -1 on exception. */
static int copy_string(JSContext *ctx, JSValue v, char *buf, size_t cap)
{
    JSCStringBuf tmp;
    size_t len;
    const char *s = JS_ToCStringLen(ctx, &len, v, &tmp);
    if (!s) return -1;
    if (len >= cap) len = cap - 1;
    memcpy(buf, s, len);
    buf[len] = 0;
    return (int)len;
}

/* ---------------------------------------------------------------- __mf: log & time */

static JSValue js_mf_log(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int level = 2;
    char msg[192];
    to_int(ctx, argv[0], &level);
    if (copy_string(ctx, argv[1], msg, sizeof(msg)) < 0) return JS_EXCEPTION;
    switch (level) {
    case 0: ESP_LOGE("js", "%s", msg); break;
    case 1: ESP_LOGW("js", "%s", msg); break;
    case 3: ESP_LOGD("js", "%s", msg); break;
    default: ESP_LOGI("js", "%s", msg); break;
    }
    return JS_UNDEFINED;
}

/* Monotonic ms since boot modulo 2^30: always a non-negative short int, deltas via ((b - a) & 0x3FFFFFFF) */
static JSValue js_mf_now_ms(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    return JS_NewInt32(ctx, (int32_t)((esp_timer_get_time() / 1000) & 0x3FFFFFFF));
}

static JSValue add_timer(JSContext *ctx, JSValue *argv, bool periodic)
{
    int ms, id;
    if (to_int(ctx, argv[0], &ms) || to_int(ctx, argv[1], &id)) return JS_EXCEPTION;
    if (ms < 1) ms = 1;
    mf_vm_timer_t *slot = NULL;
    for (int i = 0; i < MF_VM_MAX_TIMERS; i++) {
        mf_vm_timer_t *t = &g_mf_timers[i];
        if (t->active && t->id == id) {
            slot = t;
            break;
        }
        if (!t->active && !slot) slot = t;
    }
    if (!slot) return JS_ThrowRangeError(ctx, "too many timers (max %d)", MF_VM_MAX_TIMERS);
    *slot = (mf_vm_timer_t){.active = true,
                            .periodic = periodic,
                            .id = id,
                            .period_ms = (uint32_t)ms,
                            .due_us = esp_timer_get_time() + (int64_t)ms * 1000};
    return JS_UNDEFINED;
}

static JSValue js_mf_after(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    return add_timer(ctx, argv, false);
}

static JSValue js_mf_every(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    return add_timer(ctx, argv, true);
}

static JSValue js_mf_clear_timer(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int id;
    if (to_int(ctx, argv[0], &id)) return JS_EXCEPTION;
    for (int i = 0; i < MF_VM_MAX_TIMERS; i++) {
        if (g_mf_timers[i].active && g_mf_timers[i].id == id) g_mf_timers[i].active = false;
    }
    return JS_UNDEFINED;
}

/* ---------------------------------------------------------------- __mf: HAL */

static JSValue js_mf_gpio_read(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int bus;
    if (to_int(ctx, argv[0], &bus)) return JS_EXCEPTION;
    int level = mf_hal_gpio_read((uint8_t)bus);
    if (level < 0) return JS_ThrowRangeError(ctx, "no gpio bus %d", bus);
    return JS_NewInt32(ctx, level);
}

static JSValue js_mf_gpio_write(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int bus, level;
    if (to_int(ctx, argv[0], &bus) || to_int(ctx, argv[1], &level)) return JS_EXCEPTION;
    esp_err_t err = mf_hal_gpio_write((uint8_t)bus, level);
    return err == ESP_OK ? JS_UNDEFINED : throw_esp(ctx, "gpioWrite", err);
}

static JSValue js_mf_i2c_write_read(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int bus, addr, rx_len;
    size_t tx_len;
    uint8_t tx[MAX_I2C_BYTES], rx[MAX_I2C_BYTES];
    if (to_int(ctx, argv[0], &bus) || to_int(ctx, argv[1], &addr) || to_int(ctx, argv[3], &rx_len))
        return JS_EXCEPTION;
    if (read_bytes(ctx, argv[2], tx, sizeof(tx), &tx_len)) return JS_EXCEPTION;
    if (rx_len < 0 || rx_len > MAX_I2C_BYTES) return JS_ThrowRangeError(ctx, "rxLen must be 0..%d", MAX_I2C_BYTES);
    esp_err_t err = mf_hal_i2c_write_read((uint8_t)bus, (uint8_t)addr, tx, tx_len, rx, (size_t)rx_len);
    if (err != ESP_OK) return throw_esp(ctx, "i2cWriteRead", err);
    return new_u8array(ctx, rx, (size_t)rx_len);
}

static JSValue js_mf_pwm_set(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int bus;
    double duty;
    if (to_int(ctx, argv[0], &bus) || JS_ToNumber(ctx, &duty, argv[1])) return JS_EXCEPTION;
    if (!(duty >= 0)) duty = 0;
    if (duty > 65535) duty = 65535;
    esp_err_t err = mf_hal_pwm_set((uint8_t)bus, (uint32_t)duty);
    return err == ESP_OK ? JS_UNDEFINED : throw_esp(ctx, "pwmSet", err);
}

static JSValue js_mf_adc_read_mv(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int bus, mv = 0;
    if (to_int(ctx, argv[0], &bus)) return JS_EXCEPTION;
    esp_err_t err = mf_hal_adc_read_mv((uint8_t)bus, &mv);
    return err == ESP_OK ? JS_NewInt32(ctx, mv) : throw_esp(ctx, "adcReadMv", err);
}

static JSValue js_mf_uart_write(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int bus;
    size_t len;
    if (to_int(ctx, argv[0], &bus)) return JS_EXCEPTION;
    if (JS_IsString(ctx, argv[1])) {
        int n = copy_string(ctx, argv[1], (char *)s_io_buf, MAX_UART_BYTES + 1);
        if (n < 0) return JS_EXCEPTION;
        len = (size_t)n;
    } else if (read_bytes(ctx, argv[1], s_io_buf, MAX_UART_BYTES, &len)) {
        return JS_EXCEPTION;
    }
    int n = mf_hal_uart_write((uint8_t)bus, s_io_buf, len);
    if (n < 0) return JS_ThrowRangeError(ctx, "no uart bus %d", bus);
    return JS_NewInt32(ctx, n);
}

static JSValue js_mf_uart_read(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int bus;
    if (to_int(ctx, argv[0], &bus)) return JS_EXCEPTION;
    int n = mf_hal_uart_read((uint8_t)bus, s_io_buf, MAX_UART_BYTES);
    if (n < 0) return JS_ThrowRangeError(ctx, "no uart bus %d", bus);
    return new_u8array(ctx, s_io_buf, (size_t)n);
}

static JSValue js_mf_rmt_tx_pulses(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int bus, carrier;
    size_t n;
    if (to_int(ctx, argv[0], &bus) || to_int(ctx, argv[2], &carrier)) return JS_EXCEPTION;
    if (read_ints(ctx, argv[1], s_pulse_buf, MAX_RMT_PULSES, &n)) return JS_EXCEPTION;
    esp_err_t err = mf_hal_rmt_tx_pulses((uint8_t)bus, s_pulse_buf, n, carrier > 0 ? (uint32_t)carrier : 0);
    return err == ESP_OK ? JS_UNDEFINED : throw_esp(ctx, "rmtTxPulses", err);
}

static JSValue js_mf_rmt_write_leds(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int bus;
    size_t n;
    if (to_int(ctx, argv[0], &bus)) return JS_EXCEPTION;
    if (read_bytes(ctx, argv[1], s_io_buf, MAX_LED_BYTES, &n)) return JS_EXCEPTION;
    esp_err_t err = mf_hal_rmt_write_leds((uint8_t)bus, s_io_buf, n);
    return err == ESP_OK ? JS_UNDEFINED : throw_esp(ctx, "rmtWriteLeds", err);
}

/* ---------------------------------------------------------------- __mf: kv */

static JSValue js_mf_kv_get(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    char key[MF_KV_MAX_KEY + 2], value[MF_KV_MAX_VALUE + 1];
    if (copy_string(ctx, argv[0], key, sizeof(key)) < 0) return JS_EXCEPTION;
    if (mf_kv_get(key, value, sizeof(value)) < 0) return JS_NULL;
    return JS_NewString(ctx, value);
}

static JSValue js_mf_kv_set(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    char key[MF_KV_MAX_KEY + 2], value[MF_KV_MAX_VALUE + 2];
    if (copy_string(ctx, argv[0], key, sizeof(key)) < 0) return JS_EXCEPTION;
    if (copy_string(ctx, argv[1], value, sizeof(value)) < 0) return JS_EXCEPTION;
    int64_t start = esp_timer_get_time();
    esp_err_t err = mf_kv_set(key, value);
    mf_vm_extend_deadline(esp_timer_get_time() - start);
    if (err == ESP_ERR_INVALID_ARG)
        return JS_ThrowRangeError(ctx, "kv key must be 1..%d chars, value <= %d chars", MF_KV_MAX_KEY, MF_KV_MAX_VALUE);
    return err == ESP_OK ? JS_UNDEFINED : throw_esp(ctx, "kvSet", err);
}

/* ---------------------------------------------------------------- __mf: Matter */

static int matter_ids(JSContext *ctx, JSValue *argv, int *ep, int *cluster, int *id)
{
    return to_int(ctx, argv[0], ep) || to_int(ctx, argv[1], cluster) || to_int(ctx, argv[2], id);
}

static int to_matter_value(JSContext *ctx, JSValue v, double *out)
{
    if (JS_IsBool(v)) {
        *out = v == JS_TRUE ? 1 : 0;
        return 0;
    }
    return JS_ToNumber(ctx, out, v);
}

static JSValue js_mf_matter_set(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int ep, cluster, attr;
    double value;
    if (matter_ids(ctx, argv, &ep, &cluster, &attr) || to_matter_value(ctx, argv[3], &value)) return JS_EXCEPTION;
    if (!g_mf_host_ops || !g_mf_host_ops->matter_set) return JS_FALSE;
    return JS_NewBool(g_mf_host_ops->matter_set((uint16_t)ep, (uint32_t)cluster, (uint32_t)attr, value,
                                                mf_vm_current_origin(), mf_vm_current_hops()));
}

static JSValue js_mf_matter_get(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int ep, cluster, attr;
    double value = 0;
    if (matter_ids(ctx, argv, &ep, &cluster, &attr)) return JS_EXCEPTION;
    if (!g_mf_host_ops || !g_mf_host_ops->matter_get) return JS_NULL;
    switch (g_mf_host_ops->matter_get((uint16_t)ep, (uint32_t)cluster, (uint32_t)attr, &value)) {
    case 1: return JS_NewFloat64(ctx, value);
    case 2: return JS_NewBool(value != 0);
    default: return JS_NULL;
    }
}

static int extract_invoke_arg(JSContext *ctx, JSValue v, double *out)
{
    if (JS_IsUndefined(v) || JS_IsNull(v)) {
        *out = 0;
        return 0;
    }
    if (JS_IsNumber(ctx, v) || JS_IsBool(v)) {
        return to_matter_value(ctx, v, out);
    }
    /* Support typed command-field objects from @matterforge/sdk (e.g. { level }, { colorTemperatureMireds }) */
    static const char *const k_fields[] = {
        "level", "liftPercent100thsValue", "colorTemperatureMireds", "hue", "amount", "value",
    };
    for (size_t i = 0; i < sizeof(k_fields) / sizeof(k_fields[0]); i++) {
        JSValue f = JS_GetPropertyStr(ctx, v, k_fields[i]);
        if (JS_IsException(f)) return -1;
        if (!JS_IsUndefined(f) && !JS_IsNull(f)) {
            return to_matter_value(ctx, f, out);
        }
    }
    *out = 0;
    return 0;
}

static JSValue js_mf_matter_invoke(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    int ep, cluster, cmd;
    double arg = 0;
    if (matter_ids(ctx, argv, &ep, &cluster, &cmd)) return JS_EXCEPTION;
    if (extract_invoke_arg(ctx, argv[3], &arg)) return JS_EXCEPTION;
    if (!g_mf_host_ops || !g_mf_host_ops->matter_invoke) return JS_FALSE;
    return JS_NewBool(g_mf_host_ops->matter_invoke((uint16_t)ep, (uint32_t)cluster, (uint32_t)cmd, arg,
                                                   mf_vm_current_origin(), mf_vm_current_hops()));
}

/* ---------------------------------------------------------------- standard host hooks */

static int64_t get_date_ms(void)
{
    struct timeval tv;
    gettimeofday(&tv, NULL);
    return (int64_t)tv.tv_sec * 1000 + (tv.tv_usec / 1000);
}

/* Date is host-provided in mquickjs (only `new Date()`, `new Date(ms)` and Date.now()) */
JSValue js_date_constructor(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    double val;
    argc &= ~FRAME_CF_CTOR;
    if (argc == 0) {
        val = (double)get_date_ms();
    } else if (argc == 1 && JS_IsNumber(ctx, argv[0])) {
        if (JS_ToNumber(ctx, &val, argv[0])) return JS_EXCEPTION;
    } else {
        return JS_ThrowTypeError(ctx, "unsupported Date() parameter");
    }
    return JS_NewDate(ctx, val);
}

static JSValue js_print(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    for (int i = 0; i < argc; i++) {
        if (i != 0) mf_vm_log_write(NULL, " ", 1);
        if (JS_IsString(ctx, argv[i])) {
            JSCStringBuf buf;
            size_t len;
            const char *str = JS_ToCStringLen(ctx, &len, argv[i], &buf);
            if (str) mf_vm_log_write(NULL, str, len);
        } else {
            JS_PrintValueF(ctx, argv[i], JS_DUMP_LONG);
        }
    }
    mf_vm_log_write(NULL, "\n", 1);
    return JS_UNDEFINED;
}

static JSValue js_gc(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    JS_GC(ctx);
    return JS_UNDEFINED;
}

static JSValue js_date_now(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    return JS_NewFloat64(ctx, (double)get_date_ms());
}

static JSValue js_performance_now(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    return JS_NewFloat64(ctx, esp_timer_get_time() / 1000.0);
}

static JSValue js_load(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    return JS_ThrowTypeError(ctx, "load() is not supported on devices");
}

static JSValue js_setTimeout(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    return JS_ThrowTypeError(ctx, "setTimeout() is not supported, use __mf.after()");
}

static JSValue js_clearTimeout(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv)
{
    return JS_UNDEFINED;
}

/* The stdlib table must be compiled in the same translation unit as the static host functions it references */
#include "mf_stdlib_32.h"
