/*
 * mf_delta.c under sanitizers: nobody has signed its input. The fixtures come from crates/mf-bundle/src/delta.rs.
 *
 *   firmware/core/test/host/run.sh
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "mf_delta.h"

static int g_failures, g_checks;

#define CHECK(cond)                                                         \
    do {                                                                    \
        g_checks++;                                                         \
        if (!(cond)) {                                                      \
            g_failures++;                                                   \
            fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        }                                                                   \
    } while (0)

static size_t load(const char *name, uint8_t **data)
{
    char path[512];
    snprintf(path, sizeof(path), "%s/%s", FIXTURES, name);
    FILE *f = fopen(path, "rb");
    uint8_t *buf = malloc(1 << 18);
    size_t n = f ? fread(buf, 1, 1 << 18, f) : 0;
    if (f) fclose(f);
    CHECK(n > 0);
    *data = malloc(n); /* exactly, for the sanitizer */
    memcpy(*data, buf, n);
    free(buf);
    return n;
}

/* Returns what it made, or -1. The input comes in pieces of `in_step`, the output goes in pieces of `out_step`. */
static long decode(const uint8_t *base, size_t base_len, const uint8_t *patch, size_t patch_len, size_t given,
                   uint8_t *out, size_t out_len, size_t in_step, size_t out_step)
{
    mf_delta_t *d = mf_delta_new(base, base_len, out_len, patch_len);
    uint8_t *piece = malloc(in_step), *made = malloc(out_step);
    size_t n = 0;
    long result = 0;
    for (size_t off = 0; off < given && result >= 0;) {
        size_t len = given - off < in_step ? given - off : in_step;
        memcpy(piece, patch + off, len);
        off += len;
        const uint8_t *in = piece;
        for (;;) {
            int got = mf_delta_read(d, &in, &len, made, out_step);
            if (got <= 0) {
                result = got;
                break;
            }
            CHECK((size_t)got <= out_step && (size_t)got <= out_len - n);
            memcpy(out + n, made, (size_t)got);
            n += (size_t)got;
        }
        CHECK(result < 0 || len == 0);
    }
    free(piece);
    free(made);
    free(d);
    return result < 0 ? -1 : (long)n;
}

int main(void)
{
    uint8_t *base, *whole, *delta;
    size_t base_len = load("base.bin", &base), len = load("update.mfot", &whole), delta_len = load("update.mfd1", &delta);
    mf_delta_header_t h;
    mf_delta_parse_header(delta, &h);
    CHECK(h.base_len == base_len && h.update_len == len);
    CHECK(memcmp(h.base_id, base + base_len - 32, 32) == 0);
    const uint8_t *patch = delta + MF_DELTA_HEADER_LEN;
    size_t patch_len = delta_len - MF_DELTA_HEADER_LEN;
    uint8_t *out = malloc(len);

    const size_t steps[] = {1, 3, 64, 127, 1000, 100000};
    for (int i = 0; i < 6; i++) {
        for (int j = 0; j < 6; j++) {
            memset(out, 0, len);
            CHECK(decode(base, base_len, patch, patch_len, patch_len, out, len, steps[i], steps[j]) == (long)len);
            CHECK(memcmp(out, whole, len) == 0);
        }
    }

    /* Cut, longer than it says, for a shorter base, for another length */
    for (size_t n = 0; n < patch_len; n++) {
        CHECK(decode(base, base_len, patch, n, n, out, len, 100, 512) < 0 || n == 0);
        CHECK(decode(base, base_len, patch, patch_len, n, out, len, 100, 512) < (long)len);
    }
    uint8_t *longer = calloc(1, patch_len + 1);
    memcpy(longer, patch, patch_len);
    CHECK(decode(base, base_len, longer, patch_len + 1, patch_len + 1, out, len, 100, 512) < 0);
    free(longer);
    CHECK(decode(base, base_len / 2, patch, patch_len, patch_len, out, len, 100, 512) < 0);
    CHECK(decode(base, base_len, patch, patch_len, patch_len, out, len - 1, 100, 512) < 0);

    /* Anything may come out of these, but only into `out` and only from `base` */
    uint8_t *bad = malloc(patch_len);
    uint32_t rng = 1;
    for (int i = 0; i < 20000; i++) {
        memcpy(bad, patch, patch_len);
        for (int k = 0; k <= i % 4; k++) {
            rng = rng * 1664525u + 1013904223u;
            bad[(rng >> 8) % patch_len] = (uint8_t)(rng >> 24);
        }
        long n = decode(base, base_len, bad, patch_len, patch_len, out, len, 256, 512);
        CHECK(n <= (long)len);
    }
    for (int i = 0; i < 2000; i++) {
        for (size_t k = 0; k < patch_len; k++) {
            rng = rng * 1664525u + 1013904223u;
            bad[k] = k ? (uint8_t)(rng >> 24) : 0;
        }
        decode(base, base_len, bad, patch_len, patch_len, out, len, 256, 512);
    }
    free(bad);
    free(out);
    free(base);
    free(whole);
    free(delta);
    printf("delta decoder: %d checks, %d failures\n", g_checks, g_failures);
    return g_failures != 0;
}
