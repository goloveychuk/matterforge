/*
 * In-browser MicroQuickJS bytecode compiler for MatterForge (`mqjs -m32` equivalent, built by
 * scripts/build-wasm-tools.sh into packages/web/public/wasm/mquickjs.{wasm,mjs}).
 *
 * wasm32 is a native 32-bit target (JSW == 4, no JS_PTR64), so the context compiles straight to the
 * 32-bit ESP32 layout: JS_PrepareBytecode() + JS_RelocateBytecode2(..., new_base_addr = 0) yields the
 * same canonical `base_addr == 0` image the host CLI produces with JS_PrepareBytecode64to32(). The
 * canonical shared/mquickjs/generated/mf_stdlib_32.h ROM table keeps the atom numbering byte-identical
 * to the firmware stdlib (stdlib_fingerprint 808d31c9e64dfb78).
 */
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <emscripten/emscripten.h>

#include "mquickjs.h"

/* Host stubs for the C functions referenced by the ROM stdlib table. A compilation context
 * (JS_NewContext2(..., prepare_compilation = TRUE)) only uses the atom table, so these are never
 * called; they exist solely so the table links. */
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

#include "mf_stdlib_32.h"

_Static_assert(sizeof(void *) == 4, "mquickjs.wasm must be built for wasm32");
_Static_assert(sizeof(JSBytecodeHeader) == 16, "JSBytecodeHeader must match the 16-byte ESP32 JSBytecodeHeader32");

/* Compile arena; the bytecode image only holds what survives the final GC, not the arena. */
#define MF_COMPILE_MEM_SIZE (8u << 20)
/* Same filename the host CLI (crates/mf-js) passes, so the debug info and therefore the bytes match. */
#define MF_DEFAULT_FILENAME "runtime.es5.js"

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

#define MF_LOG_LIT(log, lit) mf_log_write((log), (lit), sizeof(lit) - 1)

/* Returns 0 on success: *out_buf (malloc'ed, release with free()) holds the 16-byte JSBytecodeHeader
 * (magic 0xacfb, version, base_addr = 0, unique_strings, main_func) followed by the relocatable heap
 * image. On failure returns -1 and err_buf holds a NUL-terminated message. */
EMSCRIPTEN_KEEPALIVE
int mf_mqjs_compile_32_named(const char *src, size_t src_len, const char *filename,
                             uint8_t **out_buf, uint32_t *out_len, uint16_t *out_bc_ver,
                             char *err_buf, size_t err_cap)
{
    JSContext *ctx;
    JSValue val;
    JSBytecodeHeader hdr;
    const uint8_t *data_buf;
    uint32_t data_len;
    uint8_t *mem, *res;
    mf_log_buf log = { err_buf, 0, err_cap };
    int ret = -1;

    *out_buf = NULL;
    *out_len = 0;
    *out_bc_ver = 0;
    if (err_cap)
        err_buf[0] = '\0';

    mem = malloc(MF_COMPILE_MEM_SIZE);
    if (!mem) {
        MF_LOG_LIT(&log, "out of memory");
        return -1;
    }
    ctx = JS_NewContext2(mem, MF_COMPILE_MEM_SIZE, &js_stdlib, 1);
    JS_SetContextOpaque(ctx, &log);
    JS_SetLogFunc(ctx, mf_log_write);

    val = JS_Parse(ctx, src, src_len, filename ? filename : MF_DEFAULT_FILENAME, JS_EVAL_STRIP_COL);
    if (JS_IsException(val)) {
        JSValue exc = JS_GetException(ctx);
        JS_PrintValueF(ctx, exc, JS_DUMP_LONG);
        goto done;
    }
    JS_PrepareBytecode(ctx, &hdr, &data_buf, &data_len, val);

    res = malloc(sizeof(hdr) + data_len);
    if (!res) {
        MF_LOG_LIT(&log, "out of memory");
        goto done;
    }
    memcpy(res + sizeof(hdr), data_buf, data_len);
    /* Rebase every heap pointer from the wasm linear-memory address to 0 (canonical device image) */
    if (JS_RelocateBytecode2(ctx, &hdr, res + sizeof(hdr), data_len, 0, 0)) {
        free(res);
        MF_LOG_LIT(&log, "bytecode relocation failed");
        goto done;
    }
    memcpy(res, &hdr, sizeof(hdr));
    *out_buf = res;
    *out_len = (uint32_t)(sizeof(hdr) + data_len);
    *out_bc_ver = hdr.version;
    ret = 0;
done:
    JS_FreeContext(ctx);
    free(mem);
    return ret;
}

EMSCRIPTEN_KEEPALIVE
int mf_mqjs_compile_32(const char *src, size_t src_len, uint8_t **out_buf, uint32_t *out_len,
                       uint16_t *out_bc_ver, char *err_buf, size_t err_cap)
{
    return mf_mqjs_compile_32_named(src, src_len, MF_DEFAULT_FILENAME, out_buf, out_len, out_bc_ver,
                                    err_buf, err_cap);
}

/* Smoke test on a real 32-bit engine (wasm32 shares the ESP32 JSW=4 little-endian layout): loads a
 * `base_addr == 0` bytecode image the way firmware/core/components/mquickjs_rt/mf_vm.c does
 * (JS_RelocateBytecode -> JS_LoadBytecode -> JS_Run, stub `__mf` bindings), then evaluates `probe` and
 * returns its string value in `out`. Returns 0, or -1 with the exception text in `out`. */
EMSCRIPTEN_KEEPALIVE
int mf_mqjs_run_32(const uint8_t *bc, uint32_t bc_len, const char *probe, size_t probe_len,
                   char *out, size_t out_cap)
{
    JSContext *ctx;
    JSValue val;
    uint8_t *mem, *image;
    mf_log_buf log = { out, 0, out_cap };
    int ret = -1;

    if (out_cap)
        out[0] = '\0';
    mem = malloc(MF_COMPILE_MEM_SIZE);
    /* the relocated image must outlive the context and stay 4-byte aligned (malloc: 8/16) */
    image = malloc(bc_len);
    if (!mem || !image) {
        free(mem);
        free(image);
        MF_LOG_LIT(&log, "out of memory");
        return -1;
    }
    memcpy(image, bc, bc_len);
    ctx = JS_NewContext(mem, MF_COMPILE_MEM_SIZE, &js_stdlib);
    JS_SetContextOpaque(ctx, &log);
    JS_SetLogFunc(ctx, mf_log_write);

    if (!JS_IsBytecode(image, bc_len) || JS_RelocateBytecode(ctx, image, bc_len) != 0) {
        MF_LOG_LIT(&log, "JS_RelocateBytecode failed (not 32-bit mquickjs bytecode, or stdlib/atom mismatch)");
        goto done;
    }
    val = JS_LoadBytecode(ctx, image);
    if (!JS_IsException(val))
        val = JS_Run(ctx, val);
    if (!JS_IsException(val))
        val = JS_Eval(ctx, probe, probe_len, "<probe>", JS_EVAL_RETVAL);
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
            MF_LOG_LIT(&log, "<unprintable result>");
        }
    }
done:
    JS_FreeContext(ctx);
    free(mem);
    free(image);
    return ret;
}
