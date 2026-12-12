/*
 * Host-side MicroQuickJS 64->32-bit bytecode compiler for matterforge (`mqjs -m32` equivalent).
 *
 * Links the canonical shared/mquickjs/generated/mf_stdlib_64.h ROM table (generated from
 * shared/mquickjs/mf_stdlib.c, the same definition the firmware uses), so atom numbering
 * and therefore the bytecode match the device stdlib byte-for-byte.
 */
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "mquickjs.h"

/* Host stubs for the C functions referenced by the ROM stdlib table. A compilation context
 * (JS_NewContext2(..., prepare_compilation = TRUE)) only uses the atom table, so these are
 * never called; they exist solely so the table links. */
#define MF_HOST_STUB(name) \
    JSValue name(JSContext *ctx, JSValue *this_val, int argc, JSValue *argv) \
    { (void)ctx; (void)this_val; (void)argc; (void)argv; return JS_UNDEFINED; }

MF_HOST_STUB(js_date_constructor)
static MF_HOST_STUB(js_date_now)
static MF_HOST_STUB(js_print)
static MF_HOST_STUB(js_gc)
static MF_HOST_STUB(js_load)
static MF_HOST_STUB(js_setTimeout)
static MF_HOST_STUB(js_clearTimeout)
static MF_HOST_STUB(js_performance_now)
static MF_HOST_STUB(js_mf_log)
static MF_HOST_STUB(js_mf_now_ms)
static MF_HOST_STUB(js_mf_after)
static MF_HOST_STUB(js_mf_every)
static MF_HOST_STUB(js_mf_clear_timer)
static MF_HOST_STUB(js_mf_gpio_read)
static MF_HOST_STUB(js_mf_gpio_write)
static MF_HOST_STUB(js_mf_i2c_write_read)
static MF_HOST_STUB(js_mf_pwm_set)
static MF_HOST_STUB(js_mf_adc_read_mv)
static MF_HOST_STUB(js_mf_uart_write)
static MF_HOST_STUB(js_mf_uart_read)
static MF_HOST_STUB(js_mf_rmt_tx_pulses)
static MF_HOST_STUB(js_mf_rmt_write_leds)
static MF_HOST_STUB(js_mf_kv_get)
static MF_HOST_STUB(js_mf_kv_set)
static MF_HOST_STUB(js_mf_matter_set)
static MF_HOST_STUB(js_mf_matter_get)
static MF_HOST_STUB(js_mf_matter_invoke)

#include "mf_stdlib_64.h"

typedef struct {
    char *buf;
    size_t len;
    size_t cap;
} mf_log_buf;

static void mf_log_write(void *opaque, const void *data, size_t len)
{
    mf_log_buf *b = opaque;
    if (!b || !b->buf || b->cap == 0)
        return;
    size_t room = b->cap - 1 - b->len;
    if (len > room)
        len = room;
    memcpy(b->buf + b->len, data, len);
    b->len += len;
    b->buf[b->len] = '\0';
}

/* Returns 0 on success. On success *out (malloc'ed, free with mf_mqjs_free) holds the
 * JSBytecodeHeader32 followed by the relocatable heap image (base_addr == 0). On failure,
 * err holds a NUL-terminated message. */
int mf_mqjs_compile(const char *src, size_t src_len, const char *filename, size_t mem_size,
                    uint8_t **out, size_t *out_len, uint16_t *bc_version,
                    char *err, size_t err_cap)
{
    JSContext *ctx;
    JSValue val;
    JSBytecodeHeader32 hdr;
    const uint8_t *data_buf;
    uint32_t data_len;
    uint8_t *mem, *res;
    mf_log_buf log = { err, 0, err_cap };
    int ret = -1;

    *out = NULL;
    *out_len = 0;
    if (err_cap)
        err[0] = '\0';

    /* JS_NewContext2 requires 8-byte alignment on 64-bit hosts; malloc guarantees >= 16. */
    mem = malloc(mem_size);
    if (!mem) {
        mf_log_write(&log, "out of host memory", 18);
        return -1;
    }
    ctx = JS_NewContext2(mem, mem_size, &js_stdlib, 1);
    JS_SetContextOpaque(ctx, &log);
    JS_SetLogFunc(ctx, mf_log_write);

    val = JS_Parse(ctx, src, src_len, filename, JS_EVAL_STRIP_COL);
    if (JS_IsException(val)) {
        JSValue exc = JS_GetException(ctx);
        JS_PrintValueF(ctx, exc, JS_DUMP_LONG);
        goto done;
    }
    if (JS_PrepareBytecode64to32(ctx, &hdr, &data_buf, &data_len, val)) {
        mf_log_write(&log, "could not convert the bytecode from 64 to 32 bits", 49);
        goto done;
    }
    res = malloc(sizeof(hdr) + data_len);
    if (!res) {
        mf_log_write(&log, "out of host memory", 18);
        goto done;
    }
    memcpy(res, &hdr, sizeof(hdr));
    memcpy(res + sizeof(hdr), data_buf, data_len);
    *out = res;
    *out_len = sizeof(hdr) + data_len;
    *bc_version = hdr.version;
    ret = 0;
done:
    JS_FreeContext(ctx);
    free(mem);
    return ret;
}

/* Host-side execution of an ES5 script in a full 64-bit MicroQuickJS context (same stdlib
 * table, stub `__mf` C bindings). Used for build-time smoke checks and tests; scripts can shadow
 * `__mf` with a JS mock. Returns 0 and the string value of the last expression in `out`, or
 * -1 and the exception text. */
int mf_mqjs_eval(const char *src, size_t src_len, size_t mem_size, char *out, size_t out_cap)
{
    JSContext *ctx;
    JSValue val;
    uint8_t *mem;
    mf_log_buf log = { out, 0, out_cap };
    int ret = -1;

    if (out_cap)
        out[0] = '\0';
    mem = malloc(mem_size);
    if (!mem) {
        mf_log_write(&log, "out of host memory", 18);
        return -1;
    }
    ctx = JS_NewContext(mem, mem_size, &js_stdlib);
    JS_SetContextOpaque(ctx, &log);
    JS_SetLogFunc(ctx, mf_log_write);
    val = JS_Eval(ctx, src, src_len, "<host-check>", JS_EVAL_RETVAL);
    if (JS_IsException(val)) {
        JSValue exc = JS_GetException(ctx);
        JS_PrintValueF(ctx, exc, JS_DUMP_LONG);
    } else {
        JSCStringBuf buf;
        size_t len = 0;
        const char *str = JS_ToCStringLen(ctx, &len, val, &buf);
        if (str) {
            mf_log_write(&log, str, len);
            ret = 0;
        } else {
            mf_log_write(&log, "<unprintable result>", 20);
        }
    }
    JS_FreeContext(ctx);
    free(mem);
    return ret;
}

void mf_mqjs_free(uint8_t *p)
{
    free(p);
}

size_t mf_mqjs_header32_size(void)
{
    return sizeof(JSBytecodeHeader32);
}
