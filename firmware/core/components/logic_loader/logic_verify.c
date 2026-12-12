/* Portable logic.lbc validation (no ESP-IDF calls; unit-testable on the host). */
#include <string.h>

#include "mf_cluster_wrappers.h"
#include "mf_ed25519.h"
#include "mf_logic.h"
#include "mf_stdlib_fingerprint.h"

static const uint8_t k_fingerprint[8] = MF_STDLIB_FINGERPRINT_BYTES;

static int section_ok(uint32_t off, uint32_t len, uint32_t total)
{
    return off >= MF_LOGIC_HEADER_LEN && off <= total && len <= total - off;
}

#define FAIL(msg)        \
    do {                 \
        *err = (msg);    \
        return -1;       \
    } while (0)

int mf_logic_check_header(const uint8_t *hdr144, size_t avail, const uint8_t fingerprint[8], mf_logic_header_t *out,
                          const char **err)
{
    mf_logic_header_t h;

    if (!hdr144 || avail < MF_LOGIC_HEADER_LEN) FAIL("bundle shorter than the 144-byte header");
    memcpy(&h, hdr144, sizeof(h));
    if (memcmp(h.magic, "MTLG", 4) != 0) FAIL("bad magic (expected MTLG)");
    if (h.header_len != MF_LOGIC_HEADER_LEN) FAIL("header_len != 144");
    if (h.total_len < MF_LOGIC_HEADER_LEN || h.total_len > avail) FAIL("total_len out of range");
    if (h.abi_version != MF_LOGIC_ABI_VERSION) FAIL("abi_version mismatch");
    if (h.mquickjs_bc_version != MF_MQJS_BC_VERSION) FAIL("mquickjs_bc_version mismatch");
    if (memcmp(h.stdlib_fingerprint, fingerprint ? fingerprint : k_fingerprint, sizeof(k_fingerprint)) != 0)
        FAIL("stdlib_fingerprint mismatch (bundle built for a different mquickjs stdlib)");
    if (h.reserved != 0) FAIL("reserved header field must be 0");
    if (!section_ok(h.config_offset, h.config_len, h.total_len)) FAIL("config section out of bounds");
    if (!section_ok(h.routes_offset, h.routes_len, h.total_len)) FAIL("routes section out of bounds");
    if (!section_ok(h.bytecode_offset, h.bytecode_len, h.total_len) || h.bytecode_len == 0)
        FAIL("bytecode section out of bounds");
    if (out) *out = h;
    *err = NULL;
    return 0;
}

static bool linked_in_running_firmware(uint32_t cluster_id, void *ctx)
{
    (void)ctx;
    return mf_core_has_cluster(cluster_id);
}

/* Section 1 layout (see mf_parse_config): u16 n_ep, u16 n_bus, then per endpoint u16 local_id, u16 device_type,
 * u8 slug_len, slug, u8 name_len, name, u8 cluster_count, u32 cluster_ids[cluster_count] (little-endian). */
int mf_logic_check_clusters(const uint8_t *cfg, size_t len, mf_cluster_pred_t has, void *ctx, uint32_t *missing,
                            const char **err)
{
    if (!has) has = linked_in_running_firmware;
    *missing = 0;
    if (len == 0) return 0; /* logic-only bundle */
    if (len < 4) FAIL("config section shorter than its 4-byte header");
    unsigned n_ep = cfg[0] | cfg[1] << 8;
    size_t off = 4;
    for (unsigned i = 0; i < n_ep; i++) {
        if (off + 5 > len) FAIL("config endpoint table truncated");
        off += 4;
        off += 1u + cfg[off]; /* slug */
        if (off + 1 > len) FAIL("config endpoint table truncated");
        off += 1u + cfg[off]; /* name */
        if (off + 1 > len) FAIL("config endpoint table truncated");
        unsigned n = cfg[off++];
        if (off + 4u * n > len) FAIL("config endpoint table truncated");
        for (unsigned c = 0; c < n; c++, off += 4) {
            uint32_t id = (uint32_t)cfg[off] | (uint32_t)cfg[off + 1] << 8 | (uint32_t)cfg[off + 2] << 16 |
                          (uint32_t)cfg[off + 3] << 24;
            if (!has(id, ctx)) {
                *missing = id;
                FAIL("config uses a Matter cluster that is not linked into the target firmware "
                     "(relink the firmware with it and send an MFOT bundle)");
            }
        }
    }
    *err = NULL;
    return 0;
}

int mf_logic_check_image_ex(const uint8_t *img, size_t avail, const uint8_t pubkey[32], const uint8_t fingerprint[8],
                            mf_cluster_pred_t has, void *ctx, mf_logic_view_t *out, const char **err)
{
    mf_logic_header_t h;
    uint32_t missing;

    if (mf_logic_check_header(img, avail, fingerprint, &h, err) != 0) return -1;
    if (mf_logic_check_clusters(img + h.config_offset, h.config_len, has, ctx, &missing, err) != 0) return -1;
    if (mf_ed25519_verify(h.signature, pubkey, img + MF_LOGIC_SIGNED_OFF, h.total_len - MF_LOGIC_SIGNED_OFF) != 0)
        FAIL("Ed25519 signature verification failed");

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

int mf_logic_check_image(const uint8_t *img, size_t avail, const uint8_t pubkey[32], mf_logic_view_t *out,
                         const char **err)
{
    return mf_logic_check_image_ex(img, avail, pubkey, NULL, NULL, NULL, out, err);
}
#undef FAIL
