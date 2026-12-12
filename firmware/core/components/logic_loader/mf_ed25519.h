/*
 * Self-contained Ed25519 signature VERIFICATION (RFC 8032, pure Ed25519) + SHA-512.
 * Derived from TweetNaCl (public domain, Bernstein/van Gastel/Janssen/Lange/Schwabe/Smetsers),
 * verify path only. No heap, no external dependencies; portable C99 (also unit-tested on the host).
 */
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    uint64_t h[8];
    uint64_t total;
    uint8_t buf[128];
    size_t fill;
} mf_sha512_ctx_t;

void mf_sha512_init(mf_sha512_ctx_t *ctx);
void mf_sha512_update(mf_sha512_ctx_t *ctx, const uint8_t *data, size_t len);
void mf_sha512_final(mf_sha512_ctx_t *ctx, uint8_t out[64]);

/* Returns 0 iff `sig` is a valid Ed25519 signature of msg[0..len) under public key `pk`. */
int mf_ed25519_verify(const uint8_t sig[64], const uint8_t pk[32], const uint8_t *msg, size_t len);

/* Streaming verification (~400 B of state, no message buffer): init -> update* -> final. Pure Ed25519 hashes
 * R || A || M, so the message can be fed as it arrives (e.g. a 1.7 MB firmware image straight to flash). */
typedef struct {
    mf_sha512_ctx_t sha;
    uint8_t sig[64];
    uint8_t pk[32];
    int ok; /* 0 once a malformed signature was seen or final() ran */
} mf_ed25519_verify_ctx_t;

/* Returns -1 when `sig` is already known to be invalid (non-canonical S); final() then fails too. */
int mf_ed25519_verify_init(mf_ed25519_verify_ctx_t *ctx, const uint8_t sig[64], const uint8_t pk[32]);
void mf_ed25519_verify_update(mf_ed25519_verify_ctx_t *ctx, const uint8_t *data, size_t len);
/* Returns 0 iff the signature is valid for every byte passed to update(). Single use. */
int mf_ed25519_verify_final(mf_ed25519_verify_ctx_t *ctx);

#ifdef __cplusplus
}
#endif
