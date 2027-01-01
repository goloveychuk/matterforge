/* MFD1 decoder (see mf_delta.h). */
#include "mf_delta.h"

#include <stdlib.h>
#include <string.h>

/* More than the three numbers of a record can take: 7 modelled bits with at most 2 bytes each, and 29 others with one
 * byte for 8. */
#define MAX_TAKEN 64

#define ONE   4096u
#define ADAPT 4
#define TOP   (1u << 24)

typedef struct {
    uint16_t len[32];
    uint16_t top[32][3];
} number_t;

struct mf_delta {
    const uint8_t *base;
    uint32_t base_len, update_len;
    uint32_t pos, base_pos; /* in the update, in the base */
    uint32_t diff_left, zeros_left, others_left, extra_left;
    uint8_t context;
    bool started, overrun;

    uint32_t range, code;
    size_t patch_left; /* not in `in` yet */
    uint8_t in[2 * MAX_TAKEN];
    size_t in_pos, in_len;

    number_t seek, diff_len, extra_len, zeros[4], others;
    uint16_t diff[20][256], extra[16][256];
};

static uint32_t rd32(const uint8_t *p)
{
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

void mf_delta_parse_header(const uint8_t hdr[MF_DELTA_HEADER_LEN], mf_delta_header_t *out)
{
    out->base_len = rd32(hdr + 4);
    memcpy(out->base_id, hdr + 8, sizeof(out->base_id));
    out->update_len = rd32(hdr + 40);
}

mf_delta_t *mf_delta_new(const uint8_t *base, size_t base_len, size_t update_len, size_t patch_len)
{
    mf_delta_t *d = calloc(1, sizeof(*d));
    if (!d) return NULL;
    d->base = base;
    d->base_len = (uint32_t)base_len;
    d->update_len = (uint32_t)update_len;
    d->patch_left = patch_len;
    d->range = 0xFFFFFFFFu;
    /* Every model is an array of probabilities */
    uint16_t *end = (uint16_t *)((uint8_t *)d + sizeof(*d));
    for (uint16_t *p = (uint16_t *)&d->seek; p < end; p++) *p = ONE / 2;
    return d;
}

/* ---- range decoder ---- */

static uint8_t next_byte(mf_delta_t *d)
{
    if (d->in_pos < d->in_len) return d->in[d->in_pos++];
    d->overrun = true;
    return 0;
}

static void normalize(mf_delta_t *d)
{
    while (d->range < TOP) {
        d->range <<= 8;
        d->code = d->code << 8 | next_byte(d);
    }
}

static uint32_t get_bit(mf_delta_t *d, uint16_t *p)
{
    uint32_t bound = (d->range >> 12) * *p, bit = d->code >= bound;
    if (bit) {
        d->code -= bound;
        d->range -= bound;
        *p = (uint16_t)(*p - (*p >> ADAPT));
    } else {
        d->range = bound;
        *p = (uint16_t)(*p + ((ONE - *p) >> ADAPT));
    }
    normalize(d);
    return bit;
}

static uint8_t get_byte(mf_delta_t *d, uint16_t tree[256])
{
    uint32_t node = 1;
    while (node < 256) node = node << 1 | get_bit(d, &tree[node]);
    return (uint8_t)node;
}

static uint32_t get_number(mf_delta_t *d, number_t *m)
{
    uint32_t node = 1, v = 1, context = 0;
    while (node < 32) node = node << 1 | get_bit(d, &m->len[node]);
    uint32_t len = node - 32;
    for (uint32_t i = 0; i < len; i++) {
        uint32_t bit;
        if (i < 2) {
            bit = get_bit(d, &m->top[len][context]);
            context = 1 + bit;
        } else {
            d->range >>= 1;
            bit = d->code >= d->range;
            if (bit) d->code -= d->range;
            normalize(d);
        }
        v = v << 1 | bit;
    }
    return v - 1;
}

/* ---- records ---- */

/* False: the input does not reach for the longest thing there is to decode. At the end of the patch it always does. */
static bool fill(mf_delta_t *d, const uint8_t **in, size_t *in_len)
{
    if (d->in_len - d->in_pos >= MAX_TAKEN) return true;
    memmove(d->in, d->in + d->in_pos, d->in_len - d->in_pos);
    d->in_len -= d->in_pos;
    d->in_pos = 0;
    size_t n = sizeof(d->in) - d->in_len;
    if (n > *in_len) n = *in_len;
    if (n > d->patch_left) n = d->patch_left;
    if (n) memcpy(d->in + d->in_len, *in, n);
    d->in_len += n;
    d->patch_left -= n;
    *in += n;
    *in_len -= n;
    return d->in_len >= MAX_TAKEN || d->patch_left == 0;
}

static bool start_record(mf_delta_t *d)
{
    uint32_t seek = get_number(d, &d->seek);
    d->diff_left = get_number(d, &d->diff_len);
    d->extra_left = get_number(d, &d->extra_len);
    int64_t at = (int64_t)d->base_pos + (seek & 1 ? -(int64_t)(seek >> 1) - 1 : (int64_t)(seek >> 1));
    uint64_t makes = (uint64_t)d->diff_left + d->extra_left;
    if (makes == 0 || makes > d->update_len - d->pos) return false;
    if (at < 0 || at > d->base_len || d->diff_left > d->base_len - (uint32_t)at) return false;
    d->base_pos = (uint32_t)at;
    d->context = 0;
    return true;
}

static bool start_runs(mf_delta_t *d)
{
    d->zeros_left = get_number(d, &d->zeros[d->pos & 3]);
    if (d->zeros_left > d->diff_left) return false;
    d->diff_left -= d->zeros_left;
    if (!d->diff_left) return true;
    uint32_t others = get_number(d, &d->others);
    if (others >= d->diff_left) return false;
    d->others_left = others + 1;
    d->diff_left -= d->others_left;
    d->context = (uint8_t)((d->pos + d->zeros_left) & 3);
    return true;
}

int mf_delta_read(mf_delta_t *d, const uint8_t **in, size_t *in_len, uint8_t *out, size_t out_len)
{
    size_t n = 0;
    while (n < out_len && d->pos < d->update_len) {
        if (d->zeros_left) {
            size_t run = out_len - n < d->zeros_left ? out_len - n : d->zeros_left;
            memcpy(out + n, d->base + d->base_pos, run);
            n += run;
            d->pos += (uint32_t)run;
            d->base_pos += (uint32_t)run;
            d->zeros_left -= (uint32_t)run;
            continue;
        }
        if (!fill(d, in, in_len)) break;
        if (!d->started) {
            d->started = true;
            if (next_byte(d) != 0) return -1;
            for (int i = 0; i < 4; i++) d->code = d->code << 8 | next_byte(d);
        } else if (d->others_left) {
            uint8_t b = get_byte(d, d->diff[d->context]);
            out[n++] = (uint8_t)(d->base[d->base_pos++] + b);
            d->pos++;
            d->others_left--;
            d->context = d->others_left ? 4 + (b >> 4) : 0;
        } else if (d->diff_left) {
            if (!start_runs(d)) return -1;
        } else if (d->extra_left) {
            uint8_t b = get_byte(d, d->extra[d->context]);
            out[n++] = b;
            d->pos++;
            d->extra_left--;
            d->context = b >> 4;
        } else if (!start_record(d)) {
            return -1;
        }
        if (d->overrun) return -1;
    }
    /* The patch ends with the update */
    if (d->pos == d->update_len && (*in_len || d->patch_left || d->in_pos != d->in_len)) return -1;
    return (int)n;
}
