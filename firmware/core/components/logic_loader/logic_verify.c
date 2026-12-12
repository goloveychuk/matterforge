/* Portable logic.lbc validation (no ESP-IDF calls; unit-testable on the host). */
#include <string.h>

#include "mf_ed25519.h"
#include "mf_logic.h"
#include "mf_stdlib_fingerprint.h"

static const uint8_t k_fingerprint[8] = MF_STDLIB_FINGERPRINT_BYTES;

static int section_ok(uint32_t off, uint32_t len, uint32_t total)
{
    return off >= MF_LOGIC_HEADER_LEN && off <= total && len <= total - off;
}

int mf_logic_check_image(const uint8_t *img, size_t avail, const uint8_t pubkey[32], mf_logic_view_t *out,
                         const char **err)
{
    mf_logic_header_t h;

#define FAIL(msg)        \
    do {                 \
        *err = (msg);    \
        return -1;       \
    } while (0)

    if (!img || avail < MF_LOGIC_HEADER_LEN) FAIL("bundle shorter than the 144-byte header");
    memcpy(&h, img, sizeof(h));
    if (memcmp(h.magic, "MTLG", 4) != 0) FAIL("bad magic (expected MTLG)");
    if (h.header_len != MF_LOGIC_HEADER_LEN) FAIL("header_len != 144");
    if (h.total_len < MF_LOGIC_HEADER_LEN || h.total_len > avail) FAIL("total_len out of range");
    if (h.abi_version != MF_LOGIC_ABI_VERSION) FAIL("abi_version mismatch");
    if (h.mquickjs_bc_version != MF_MQJS_BC_VERSION) FAIL("mquickjs_bc_version mismatch");
    if (memcmp(h.stdlib_fingerprint, k_fingerprint, sizeof(k_fingerprint)) != 0)
        FAIL("stdlib_fingerprint mismatch (bundle built for a different mquickjs stdlib)");
    if (h.reserved != 0) FAIL("reserved header field must be 0");
    if (!section_ok(h.config_offset, h.config_len, h.total_len)) FAIL("config section out of bounds");
    if (!section_ok(h.routes_offset, h.routes_len, h.total_len)) FAIL("routes section out of bounds");
    if (!section_ok(h.bytecode_offset, h.bytecode_len, h.total_len) || h.bytecode_len == 0)
        FAIL("bytecode section out of bounds");
    if (mf_ed25519_verify(h.signature, pubkey, img + MF_LOGIC_SIGNED_OFF, h.total_len - MF_LOGIC_SIGNED_OFF) != 0)
        FAIL("Ed25519 signature verification failed");
#undef FAIL

    out->hdr = (const mf_logic_header_t *)img;
    out->config = img + h.config_offset;
    out->config_len = h.config_len;
    out->routes = img + h.routes_offset;
    out->routes_len = h.routes_len;
    out->bytecode = img + h.bytecode_offset;
    out->bytecode_len = h.bytecode_len;
    out->bundle_seq = h.bundle_seq;
    *err = NULL;
    return 0;
}
