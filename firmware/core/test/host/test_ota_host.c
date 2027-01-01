/*
 * Host unit test for the portable OTA verification code:
 *   - mf_ed25519 one-shot + streaming (init/update/final) against RFC 8032 §7.1 test vectors
 *   - streaming verification of synthetic, freshly signed MFFW / MFOT envelopes fed in random chunk sizes
 *   - mf_ota_check_header / mf_ota_check_fw_image policy checks
 *   - MTLG header, Section 1 cluster and signature checks (mf_logic_check_image[_ex])
 *   - the reported SoftwareVersion through logic updates, crashes and rollbacks: the real mf_ota.c and logic_slots.c on
 *     simulated flash (stub/idf.c), where every boot is a process of its own
 *
 *   firmware/core/test/host/run.sh
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Pull in the verifier's static field/group arithmetic to build a test-only signer (TweetNaCl crypto_sign) */
#include "mf_ed25519.c"

#include "idf.h"
#include "mf_cluster_wrappers.h"
#include "mf_logic.h"
#include "mf_ota.h"
#include "mf_stdlib_fingerprint.h"

static int g_failures, g_checks;

#define CHECK(cond)                                                              \
    do {                                                                         \
        g_checks++;                                                              \
        if (!(cond)) {                                                           \
            g_failures++;                                                        \
            fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond);      \
        }                                                                        \
    } while (0)

/* ---- stub for logic_verify.c's default predicate: clusters "linked into the running firmware" ---- */
static uint32_t g_linked_mask;

bool mf_core_has_cluster(uint32_t cluster_id)
{
    int bit = mf_cluster_canonical_bit(cluster_id);
    return bit >= 0 && (g_linked_mask >> bit & 1u);
}

/* ---- helpers ---- */

static void hex2bin(uint8_t *out, const char *hex)
{
    for (size_t i = 0; hex[2 * i]; i++) {
        unsigned v;
        sscanf(hex + 2 * i, "%2x", &v);
        out[i] = (uint8_t)v;
    }
}

static void sha512(uint8_t out[64], const uint8_t *a, size_t an, const uint8_t *b, size_t bn, const uint8_t *c,
                   size_t cn)
{
    mf_sha512_ctx_t ctx;
    mf_sha512_init(&ctx);
    mf_sha512_update(&ctx, a, an);
    if (b) mf_sha512_update(&ctx, b, bn);
    if (c) mf_sha512_update(&ctx, c, cn);
    mf_sha512_final(&ctx, out);
}

/* RFC 8032 Ed25519 signing (deterministic), test-only */
static void test_sign(uint8_t sig[64], uint8_t pk[32], const uint8_t seed[32], const uint8_t *m, size_t n)
{
    uint8_t d[64], r[64], h[64];
    i64 x[64];
    gf p[4];
    sha512(d, seed, 32, NULL, 0, NULL, 0);
    d[0] &= 248;
    d[31] &= 127;
    d[31] |= 64;
    scalarbase(p, d);
    pack(pk, p);
    sha512(r, d + 32, 32, m, n, NULL, 0);
    reduce(r);
    scalarbase(p, r);
    pack(sig, p);
    sha512(h, sig, 32, pk, 32, m, n);
    reduce(h);
    memset(x, 0, sizeof(x));
    for (int i = 0; i < 32; i++) x[i] = (uint64_t)r[i];
    for (int i = 0; i < 32; i++)
        for (int j = 0; j < 32; j++) x[i + j] += h[i] * (uint64_t)d[j];
    modL(sig + 32, x);
}

static uint32_t g_rng = 0x12345678u;
static uint32_t rnd(void)
{
    g_rng ^= g_rng << 13;
    g_rng ^= g_rng >> 17;
    g_rng ^= g_rng << 5;
    return g_rng;
}

/* Streams msg through init/update/final in random chunk sizes (1..max_chunk) */
static int stream_verify(const uint8_t sig[64], const uint8_t pk[32], const uint8_t *msg, size_t len, size_t max_chunk)
{
    mf_ed25519_verify_ctx_t ctx;
    if (mf_ed25519_verify_init(&ctx, sig, pk) != 0) return -1;
    for (size_t off = 0; off < len;) {
        size_t n = 1 + rnd() % max_chunk;
        if (n > len - off) n = len - off;
        mf_ed25519_verify_update(&ctx, msg + off, n);
        off += n;
    }
    return mf_ed25519_verify_final(&ctx);
}

/* ---- 1. RFC 8032 §7.1 vectors ---- */

static const struct {
    const char *seed, *pk, *msg, *sig;
} k_rfc8032[] = {
    {"9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
     "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a", "",
     "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24"
     "655141438e7a100b"},
    {"4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
     "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c", "72",
     "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aee"
     "b00d291612bb0c00"},
    {"c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
     "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025", "af82",
     "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28d"
     "c027beceea1ec40a"},
};

static void test_rfc8032(void)
{
    for (size_t t = 0; t < sizeof(k_rfc8032) / sizeof(k_rfc8032[0]); t++) {
        uint8_t seed[32], pk[32], sig[64], msg[8], mysig[64], mypk[32];
        size_t n = strlen(k_rfc8032[t].msg) / 2;
        hex2bin(seed, k_rfc8032[t].seed);
        hex2bin(pk, k_rfc8032[t].pk);
        hex2bin(sig, k_rfc8032[t].sig);
        hex2bin(msg, k_rfc8032[t].msg);

        CHECK(mf_ed25519_verify(sig, pk, msg, n) == 0);
        CHECK(stream_verify(sig, pk, msg, n, 1) == 0);
        /* the test signer reproduces the RFC signature byte-for-byte */
        test_sign(mysig, mypk, seed, msg, n);
        CHECK(memcmp(mypk, pk, 32) == 0);
        CHECK(memcmp(mysig, sig, 64) == 0);

        uint8_t bad[64];
        memcpy(bad, sig, 64);
        bad[5] ^= 0x10;
        CHECK(mf_ed25519_verify(bad, pk, msg, n) != 0);
        CHECK(stream_verify(bad, pk, msg, n, 1) != 0);
        if (n) {
            msg[0] ^= 1;
            CHECK(mf_ed25519_verify(sig, pk, msg, n) != 0);
            CHECK(stream_verify(sig, pk, msg, n, 1) != 0);
        }
        /* non-canonical S (>= L) is rejected up front by init() */
        memcpy(bad, sig, 64);
        bad[63] |= 0xF0;
        mf_ed25519_verify_ctx_t ctx;
        CHECK(mf_ed25519_verify_init(&ctx, bad, pk) != 0);
        CHECK(mf_ed25519_verify_final(&ctx) != 0);
    }
    printf("RFC 8032 vectors: one-shot + streaming + signer OK\n");
}

/* ---- 2. large message: one-shot == streaming for any chunking ---- */

static const uint8_t k_seed[32] = "matterforge-host-test-seed-0001";

static void test_large_stream(void)
{
    size_t len = 300 * 1024 + 77;
    uint8_t *m = malloc(len), sig[64], pk[32];
    for (size_t i = 0; i < len; i++) m[i] = (uint8_t)rnd();
    test_sign(sig, pk, k_seed, m, len);
    CHECK(mf_ed25519_verify(sig, pk, m, len) == 0);
    CHECK(stream_verify(sig, pk, m, len, 1) == 0);
    CHECK(stream_verify(sig, pk, m, len, 127) == 0);
    CHECK(stream_verify(sig, pk, m, len, 4096) == 0);
    m[len / 2] ^= 0x80;
    CHECK(stream_verify(sig, pk, m, len, 1000) != 0);
    free(m);
    printf("300 KB streaming verify (chunks 1/127/4096 B) OK\n");
}

/* ---- 3. synthetic MTLG / MFFW / MFOT ---- */

#define CHIP_C6 0x000D
#define PID     0x9A31

static void put32(uint8_t *p, uint32_t v)
{
    for (int i = 0; i < 4; i++) p[i] = (uint8_t)(v >> (8 * i));
}

/* MTLG with one endpoint using `clusters`, signed with k_seed */
static size_t build_mtlg(uint8_t *out, uint64_t seq, const uint32_t *clusters, uint8_t n_clusters)
{
    static const uint8_t fp[8] = MF_STDLIB_FINGERPRINT_BYTES;
    uint8_t cfg[64];
    size_t c = 0;
    cfg[c++] = 1, cfg[c++] = 0;                       /* 1 endpoint */
    cfg[c++] = 0, cfg[c++] = 0;                       /* 0 buses */
    cfg[c++] = 1, cfg[c++] = 0;                       /* local_id 1 */
    cfg[c++] = 0x01, cfg[c++] = 0x01;                 /* device type 0x0101 */
    cfg[c++] = 4, memcpy(cfg + c, "lamp", 4), c += 4; /* slug */
    cfg[c++] = 4, memcpy(cfg + c, "Lamp", 4), c += 4; /* name */
    cfg[c++] = n_clusters;
    for (uint8_t i = 0; i < n_clusters; i++, c += 4) put32(cfg + c, clusters[i]);
    const uint8_t routes[2] = {0, 0};
    const uint8_t bc[40] = {0x42, 1, 2, 3};

    mf_logic_header_t h;
    memset(&h, 0, sizeof(h));
    memcpy(h.magic, "MTLG", 4);
    h.header_len = MF_LOGIC_HEADER_LEN;
    h.abi_version = MF_LOGIC_ABI_VERSION;
    h.bundle_seq = seq;
    h.mquickjs_bc_version = MF_MQJS_BC_VERSION;
    memcpy(h.stdlib_fingerprint, fp, 8);
    h.config_offset = MF_LOGIC_HEADER_LEN;
    h.config_len = (uint32_t)c;
    h.routes_offset = h.config_offset + h.config_len;
    h.routes_len = sizeof(routes);
    h.bytecode_offset = h.routes_offset + h.routes_len;
    h.bytecode_len = sizeof(bc);
    h.total_len = h.bytecode_offset + h.bytecode_len;
    memcpy(out, &h, sizeof(h));
    memcpy(out + h.config_offset, cfg, c);
    memcpy(out + h.routes_offset, routes, sizeof(routes));
    memcpy(out + h.bytecode_offset, bc, sizeof(bc));
    uint8_t pk[32];
    test_sign(out + 8, pk, k_seed, out + MF_LOGIC_SIGNED_OFF, h.total_len - MF_LOGIC_SIGNED_OFF);
    return h.total_len;
}

static size_t build_envelope(uint8_t *out, const char magic[4], uint32_t seq, const uint8_t *fw, uint32_t fw_len,
                             const uint8_t *logic, uint32_t logic_len, uint32_t mask)
{
    static const uint8_t fp[8] = MF_STDLIB_FINGERPRINT_BYTES;
    mf_ota_header_t h;
    memset(&h, 0, sizeof(h));
    memcpy(h.magic, magic, 4);
    h.header_len = MF_OTA_HEADER_LEN;
    h.abi_version = MF_LOGIC_ABI_VERSION;
    h.ota_seq = seq;
    h.chip_id = CHIP_C6;
    h.product_id = PID;
    h.fw_len = fw_len;
    h.logic_len = logic_len;
    memcpy(h.fw_stdlib_fp, fp, 8);
    h.fw_cluster_mask = mask;
    memcpy(out, &h, sizeof(h));
    memcpy(out + MF_OTA_HEADER_LEN, fw, fw_len);
    if (logic_len) memcpy(out + MF_OTA_HEADER_LEN + fw_len, logic, logic_len);
    size_t total = MF_OTA_HEADER_LEN + fw_len + logic_len;
    uint8_t pk[32];
    test_sign(out + 8, pk, k_seed, out + MF_OTA_SIGNED_OFF, total - MF_OTA_SIGNED_OFF);
    return total;
}

/* Mirrors mf_ota.c's streaming path: header check before "erasing", then signature over [72..total) in chunks */
static int stream_envelope(const uint8_t *buf, size_t total, const uint8_t pk[32], const mf_ota_policy_t *pol,
                           mf_ota_header_t *h, const char **err)
{
    if (mf_ota_check_header(buf, pol, h, err) != 0) return -1;
    if (mf_ota_check_fw_image(buf + MF_OTA_HEADER_LEN, pol->chip_id, err) != 0) return -1;
    mf_ed25519_verify_ctx_t ctx;
    if (mf_ed25519_verify_init(&ctx, h->signature, pk) != 0) return -1;
    for (size_t off = MF_OTA_SIGNED_OFF; off < total;) {
        size_t n = 1 + rnd() % 1460;
        if (n > total - off) n = total - off;
        mf_ed25519_verify_update(&ctx, buf + off, n);
        off += n;
    }
    if (mf_ed25519_verify_final(&ctx) != 0) {
        *err = "signature";
        return -1;
    }
    return 0;
}

static void test_envelopes(void)
{
    uint8_t pk[32], dummy[64];
    test_sign(dummy, pk, k_seed, NULL, 0);

    uint32_t fw_len = 180 * 1024 + 13;
    uint8_t *fw = malloc(fw_len);
    for (uint32_t i = 0; i < fw_len; i++) fw[i] = (uint8_t)rnd();
    fw[0] = 0xE9;
    fw[12] = CHIP_C6 & 0xFF;
    fw[13] = CHIP_C6 >> 8;

    const uint32_t on_off_level[] = {0x0006, 0x0008};
    uint8_t mtlg[512];
    size_t mtlg_len = build_mtlg(mtlg, 41, on_off_level, 2);
    uint32_t mask = (1u << mf_cluster_canonical_bit(0x0006)) | (1u << mf_cluster_canonical_bit(0x0008));

    uint8_t *buf = malloc(MF_OTA_HEADER_LEN + fw_len + sizeof(mtlg));
    mf_ota_policy_t pol = {
        .chip_id = CHIP_C6, .product_id = PID, .max_seq = 40, .fw_slot_size = 0x1E0000, .logic_slot_size = 0x10000};
    mf_ota_header_t h;
    const char *err = NULL;

    /* MFFW */
    size_t total = build_envelope(buf, "MFFW", 42, fw, fw_len, NULL, 0, mask);
    pol.total_len = total;
    CHECK(stream_envelope(buf, total, pk, &pol, &h, &err) == 0);
    CHECK(h.ota_seq == 42 && h.fw_len == fw_len && h.logic_len == 0);
    buf[MF_OTA_HEADER_LEN + 1000] ^= 1; /* tampered firmware byte */
    CHECK(stream_envelope(buf, total, pk, &pol, &h, &err) != 0 && !strcmp(err, "signature"));
    buf[MF_OTA_HEADER_LEN + 1000] ^= 1;
    buf[80] ^= 1; /* tampered signed header field (chip_id) -> policy rejects before any flash work */
    CHECK(mf_ota_check_header(buf, &pol, &h, &err) != 0);
    buf[80] ^= 1;
    printf("MFFW (%zu B) streaming verify + tamper detection OK\n", total);

    /* policy checks (all before erasing flash) */
    mf_ota_policy_t p2 = pol;
    p2.max_seq = 42;
    CHECK(mf_ota_check_header(buf, &p2, &h, &err) != 0); /* anti-rollback */
    p2 = pol;
    p2.chip_id = 0x0005;
    CHECK(mf_ota_check_header(buf, &p2, &h, &err) != 0); /* C3 device */
    p2 = pol;
    p2.product_id = 0x8000;
    CHECK(mf_ota_check_header(buf, &p2, &h, &err) != 0); /* other product */
    p2 = pol;
    p2.total_len = total + 1;
    CHECK(mf_ota_check_header(buf, &p2, &h, &err) != 0); /* length mismatch */
    p2 = pol;
    p2.fw_slot_size = fw_len - 1;
    CHECK(mf_ota_check_header(buf, &p2, &h, &err) != 0); /* does not fit ota_N */
    CHECK(mf_ota_check_header(fw, &pol, &h, &err) != 0); /* raw unsigned 0xE9 image */
    uint8_t wild[MF_OTA_HEADER_LEN];
    memcpy(wild, buf, sizeof(wild));
    wild[82] = wild[83] = 0; /* product_id 0 */
    CHECK(mf_ota_check_header(wild, &pol, &h, &err) != 0);
    p2 = pol;
    p2.allow_wildcard_product = true;
    CHECK(mf_ota_check_header(wild, &p2, &h, &err) == 0);
    uint8_t badfw[16];
    memcpy(badfw, fw, 16);
    badfw[12] = 0x05;
    CHECK(mf_ota_check_fw_image(badfw, CHIP_C6, &err) != 0);
    printf("MFFW/MFOT header policy (seq, chip, product, length, bounds, wildcard, 0xE9) OK\n");

    /* MFOT */
    total = build_envelope(buf, "MFOT", 43, fw, fw_len, mtlg, (uint32_t)mtlg_len, mask);
    pol.total_len = total;
    pol.max_seq = 42;
    CHECK(stream_envelope(buf, total, pk, &pol, &h, &err) == 0);
    CHECK(h.logic_len == mtlg_len);
    const uint8_t *inner = buf + MF_OTA_HEADER_LEN + h.fw_len;
    mf_logic_header_t lh;
    CHECK(mf_logic_check_header(inner, h.logic_len, h.fw_stdlib_fp, &lh, &err) == 0);
    CHECK(lh.total_len == h.logic_len && lh.bundle_seq == 41);
    mf_logic_view_t view;
    uint32_t fw_mask = h.fw_cluster_mask;
    CHECK(mf_logic_check_image_ex(inner, h.logic_len, pk, h.fw_stdlib_fp, mf_ota_cluster_in_mask, &fw_mask, &view,
                                  &err) == 0);
    CHECK(view.bundle_seq == 41 && view.bytecode_len == 40);
    /* new firmware without LevelControl -> inner bundle rejected with the missing cluster */
    uint32_t only_onoff = 1u << mf_cluster_canonical_bit(0x0006), missing = 0;
    CHECK(mf_logic_check_image_ex(inner, h.logic_len, pk, NULL, mf_ota_cluster_in_mask, &only_onoff, &view, &err) != 0);
    CHECK(mf_logic_check_clusters(inner + lh.config_offset, lh.config_len, mf_ota_cluster_in_mask, &only_onoff, &missing,
                                  &err) != 0 &&
          missing == 0x0008);
    /* running firmware (stub) only links OnOff: a plain MTLG upload must fail the hard cluster check */
    g_linked_mask = only_onoff;
    CHECK(mf_logic_check_image(mtlg, mtlg_len, pk, &view, &err) != 0);
    g_linked_mask = mask;
    CHECK(mf_logic_check_image(mtlg, mtlg_len, pk, &view, &err) == 0);
    /* MFFW must not carry a logic bundle */
    memcpy(buf, "MFFW", 4);
    CHECK(mf_ota_check_header(buf, &pol, &h, &err) != 0);
    memcpy(buf, "MFOT", 4);
    /* tampered inner logic byte breaks the outer envelope signature too */
    buf[total - 3] ^= 0x55;
    CHECK(stream_envelope(buf, total, pk, &pol, &h, &err) != 0);
    printf("MFOT (%zu B: fw %u + MTLG %zu) outer + inner verify, fw_cluster_mask check OK\n", total, fw_len,
           mtlg_len);

    free(buf);
    free(fw);
}

/* ---- 4. SoftwareVersion after a logic update that fails ---- */

static int g_slot;
static uint32_t g_expect_seq, g_expect_ver, g_update_seq;

/* Like vm_task: picks the logic and resolves a rollback before anything reads the version */
static void start_device(void)
{
    mf_logic_view_t view;
    const char *err;
    CHECK(mf_logic_init() == ESP_OK);
    CHECK(mf_ota_init(NULL) == ESP_OK);
    esp_err_t selected = mf_logic_select_boot(&g_slot, &view, &err);
    mf_ota_resolve_logic_rollback();
    CHECK((selected == ESP_OK ? view.bundle_seq : 0) == g_expect_seq);
    CHECK(mf_ota_get_sw_ver() == g_expect_ver);
}

static int app_idle(void)
{
    start_device();
    return g_failures;
}

static int app_healthy(void)
{
    start_device();
    mf_logic_mark_healthy(g_slot);
    return g_failures;
}

static int app_update(void)
{
    static const uint32_t on_off[] = {0x0006};
    uint8_t mtlg[512];
    const char *err = NULL;
    char msg[64];
    mf_ota_result_t res;
    start_device();
    if (g_expect_seq) mf_logic_mark_healthy(g_slot);
    size_t len = build_mtlg(mtlg, g_update_seq, on_off, 1);
    CHECK(mf_ota_begin(MF_OTA_SRC_MATTER, len, &err) == ESP_OK);
    CHECK(mf_ota_write(mtlg, len, &err) == ESP_OK);
    CHECK(mf_ota_finalize(&res, &err) == ESP_OK);
    CHECK(mf_ota_apply(&res, msg, sizeof(msg)) == ESP_OK && res.reboot);
    CHECK(mf_ota_get_sw_ver() == g_update_seq);
    return g_failures;
}

/* The third watchdog trip, without a restart */
static int app_watchdog(void)
{
    start_device();
    mf_logic_set_state(g_slot, MF_SLOT_INVALID);
    mf_ota_resolve_logic_rollback();
    CHECK(mf_ota_get_sw_ver() == g_update_seq);
    return g_failures;
}

/* `seq` is the logic that must run after this boot (0 = none), `ver` the version that must be reported */
static void boot(esp_reset_reason_t why, int (*app)(void), uint32_t seq, uint32_t ver)
{
    g_expect_seq = seq;
    g_expect_ver = ver;
    CHECK(idf_boot(why, app) == 0);
}

static void blank_device(void)
{
    uint8_t pk[32], dummy[64];
    test_sign(dummy, pk, k_seed, NULL, 0);
    idf_erase_all();
    nvs_set("mf", "logic_pubkey", pk, sizeof(pk));
    g_linked_mask = 1u << mf_cluster_canonical_bit(0x0006);
}

static void test_versions(void)
{
    /* A crash on trial: back to the previous logic and its version, also after further boots */
    blank_device();
    g_update_seq = 10;
    boot(ESP_RST_SW, app_update, 0, 1);
    g_update_seq = 20;
    boot(ESP_RST_SW, app_update, 10, 10);
    boot(ESP_RST_SW, app_idle, 20, 20);
    boot(ESP_RST_PANIC, app_idle, 10, 10);
    boot(ESP_RST_SW, app_idle, 10, 10);
    /* The next update works, and a crash after its trial is no reason to go back */
    g_update_seq = 30;
    boot(ESP_RST_SW, app_update, 10, 10);
    boot(ESP_RST_SW, app_healthy, 30, 30);
    boot(ESP_RST_PANIC, app_idle, 30, 30);

    /* Too many boots without passing the trial */
    g_update_seq = 40;
    boot(ESP_RST_SW, app_update, 30, 30);
    for (int i = 0; i < CONFIG_MF_LOGIC_MAX_BOOT_ATTEMPTS; i++) boot(ESP_RST_SW, app_idle, 40, 40);
    boot(ESP_RST_SW, app_idle, 30, 30);

    /* The watchdog, which goes back without a restart */
    g_update_seq = 50;
    boot(ESP_RST_SW, app_update, 30, 30);
    g_update_seq = 30;
    boot(ESP_RST_SW, app_watchdog, 50, 50);
    boot(ESP_RST_SW, app_idle, 30, 30);

    /* The first logic of a device fails: there is none to go back to */
    blank_device();
    g_update_seq = 10;
    boot(ESP_RST_SW, app_update, 0, 1);
    boot(ESP_RST_SW, app_idle, 10, 10);
    boot(ESP_RST_PANIC, app_idle, 0, 1);
    printf("SoftwareVersion follows logic rollbacks (crash, boot attempts, watchdog) OK\n");
}

int main(void)
{
    test_rfc8032();
    test_large_stream();
    test_envelopes();
    test_versions();
    printf("%d checks, %d failures\n", g_checks, g_failures);
    return g_failures ? 1 : 0;
}
