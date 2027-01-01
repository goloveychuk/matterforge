/*
 * Decoder of MFD1 updates: a signed MFFW / MFOT as the difference to the firmware that runs here. The format is described
 * in crates/mf-bundle/src/delta.rs, which makes them.
 *
 * Nobody has signed what comes in: the engine (mf_ota.c) checks the signature of what comes out. So every length is
 * checked here, and each byte of output or record costs input.
 *
 * Portable (no ESP-IDF calls; host unit-tested).
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define MF_DELTA_HEADER_LEN 44 /* "MFD1" | u32 base_len | u8 base_id[32] | u32 update_len */

typedef struct {
    uint32_t base_len;
    uint8_t base_id[32]; /* the SHA-256 at the end of firmware.bin */
    uint32_t update_len;
} mf_delta_header_t;

void mf_delta_parse_header(const uint8_t hdr[MF_DELTA_HEADER_LEN], mf_delta_header_t *out);

typedef struct mf_delta mf_delta_t;

/* About 21 KB. `base` must stay valid. NULL: no memory. Release with free(). */
mf_delta_t *mf_delta_new(const uint8_t *base, size_t base_len, size_t update_len, size_t patch_len);

/* Takes input from *in and returns how many bytes of the update it wrote to `out`, 0: it has taken all input and needs
 * more, -1: damaged. A few bytes of input can make megabytes of output. */
int mf_delta_read(mf_delta_t *d, const uint8_t **in, size_t *in_len, uint8_t *out, size_t out_len);

#ifdef __cplusplus
}
#endif
