/* Portable MFFW/MFOT envelope checks (no ESP-IDF calls; unit-testable on the host). */
#include <string.h>

#include "mf_cluster_wrappers.h"
#include "mf_ota.h"

#define FAIL(msg)        \
    do {                 \
        *err = (msg);    \
        return -1;       \
    } while (0)

int mf_ota_check_header(const uint8_t hdr[MF_OTA_HEADER_LEN], const mf_ota_policy_t *p, mf_ota_header_t *out,
                        const char **err)
{
    mf_ota_header_t h;
    memcpy(&h, hdr, sizeof(h));
    bool combo = memcmp(h.magic, "MFOT", 4) == 0;
    if (!combo && memcmp(h.magic, "MFFW", 4) != 0) FAIL("bad magic (expected MFFW or MFOT)");
    if (h.header_len != MF_OTA_HEADER_LEN) FAIL("header_len != 128");
    if (h.abi_version != MF_LOGIC_ABI_VERSION) FAIL("abi_version mismatch");
    if (h.chip_id != p->chip_id) FAIL("chip_id mismatch (image built for another ESP chip)");
    if (h.product_id != p->product_id && !(h.product_id == 0 && p->allow_wildcard_product))
        FAIL("product_id mismatch (image built for another device)");
    if (h.ota_seq <= p->max_seq) FAIL("anti-rollback: ota_seq must be greater than every previously applied update");
    for (size_t i = 0; i < sizeof(h.reserved); i++) {
        if (h.reserved[i]) FAIL("reserved header bytes must be 0");
    }
    if (h.fw_len < 256 || h.fw_len > p->fw_slot_size) FAIL("fw_len out of range for the ota partition");
    if (combo) {
        if (h.logic_len < MF_LOGIC_HEADER_LEN || h.logic_len > p->logic_slot_size)
            FAIL("logic_len out of range for the logic slot");
    } else if (h.logic_len != 0) {
        FAIL("MFFW must not carry a logic bundle (logic_len != 0)");
    }
    if (h.fw_cluster_mask >> MF_CANONICAL_CLUSTER_COUNT) FAIL("fw_cluster_mask has unknown cluster bits");
    uint64_t total = (uint64_t)MF_OTA_HEADER_LEN + h.fw_len + h.logic_len;
    if (p->total_len && total != p->total_len) FAIL("payload length does not match header_len + fw_len + logic_len");
    if (out) *out = h;
    *err = NULL;
    return 0;
}

int mf_ota_check_fw_image(const uint8_t img16[16], uint16_t chip_id, const char **err)
{
    if (img16[0] != 0xE9) FAIL("embedded firmware is not an ESP-IDF app image (magic 0xE9)");
    uint16_t id = (uint16_t)(img16[12] | img16[13] << 8); /* esp_image_header_t.chip_id */
    if (id != chip_id) FAIL("embedded firmware chip_id mismatch");
    *err = NULL;
    return 0;
}

bool mf_ota_cluster_in_mask(uint32_t cluster_id, void *ctx)
{
    int bit = mf_cluster_canonical_bit(cluster_id);
    return bit >= 0 && (*(const uint32_t *)ctx >> bit & 1u);
}
#undef FAIL
