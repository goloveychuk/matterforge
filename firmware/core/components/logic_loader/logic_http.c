/* HTTP endpoint (Wi-Fi SKUs): GET /api/status, POST /api/ota streamed through the
 * unified mf_ota engine, with CORS + preflight so the browser flasher can push over the LAN. Thread SKUs build with
 * CONFIG_MF_LOGIC_HTTP_ENABLE=n and update through Matter BDX OTA only. */
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "esp_err.h"
#include "sdkconfig.h"

#include "mf_logic.h"

#if CONFIG_MF_LOGIC_HTTP_ENABLE

#include "esp_app_desc.h"
#include "esp_heap_caps.h"
#include "esp_http_server.h"
#include "esp_log.h"
#include "esp_ota_ops.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "soc/soc_caps.h"

#include "mf_cluster_wrappers.h"
#include "mf_ota.h"
#include "mf_stdlib_fingerprint.h"

static const char *TAG = "mf_http";

#if CONFIG_OPENTHREAD_ENABLED
#if CONFIG_OPENTHREAD_MTD
#define MF_RADIO "thread-mtd"
#else
#define MF_RADIO "thread"
#endif
#else
#define MF_RADIO "wifi"
#endif

#define STATUS_BUF 2304

/* What a bundle can rely on beyond clusters and stdlib, as in sdk-manifest.json (scripts/package-sdk.sh) */
#if SOC_MCPWM_SUPPORTED
#define MF_FEATURES "\"light_link\",\"ac_dimmer\""
#else
#define MF_FEATURES "\"light_link\""
#endif

static mf_logic_http_hooks_t s_hooks;
static httpd_handle_t s_server;

static size_t json_escape(char *dst, size_t cap, const char *src)
{
    size_t n = 0;
    for (; src && *src && n + 7 < cap; src++) {
        unsigned char c = (unsigned char)*src;
        if (c == '"' || c == '\\') {
            dst[n++] = '\\';
            dst[n++] = (char)c;
        } else if (c < 0x20) {
            n += snprintf(dst + n, cap - n, "\\u%04x", c);
        } else {
            dst[n++] = (char)c;
        }
    }
    dst[n] = 0;
    return n;
}

static void set_cors(httpd_req_t *req)
{
    httpd_resp_set_hdr(req, "Access-Control-Allow-Origin", "*");
    httpd_resp_set_hdr(req, "Access-Control-Allow-Methods", "GET, POST, OPTIONS");
    httpd_resp_set_hdr(req, "Access-Control-Allow-Headers", "Content-Type");
}

static esp_err_t send_json(httpd_req_t *req, const char *status, const char *body)
{
    set_cors(req);
    httpd_resp_set_status(req, status);
    httpd_resp_set_type(req, "application/json");
    return httpd_resp_sendstr(req, body);
}

static esp_err_t send_error(httpd_req_t *req, const char *status, const char *msg)
{
    char esc[200], body[256];
    json_escape(esc, sizeof(esc), msg);
    snprintf(body, sizeof(body), "{\"ok\":false,\"error\":\"%s\"}", esc);
    ESP_LOGW(TAG, "POST %s rejected: %s", req->uri, msg);
    return send_json(req, status, body);
}

static esp_err_t options_any(httpd_req_t *req)
{
    set_cors(req);
    /* Chrome Private/Local Network Access preflight from an https:// origin */
    httpd_resp_set_hdr(req, "Access-Control-Allow-Private-Network", "true");
    httpd_resp_set_hdr(req, "Access-Control-Max-Age", "600");
    httpd_resp_set_status(req, "204 No Content");
    return httpd_resp_send(req, NULL, 0);
}

static const char *fw_state_name(void)
{
    esp_ota_img_states_t st;
    if (esp_ota_get_state_partition(esp_ota_get_running_partition(), &st) != ESP_OK) return "n/a";
    switch (st) {
    case ESP_OTA_IMG_PENDING_VERIFY: return "PendingVerify";
    case ESP_OTA_IMG_VALID: return "Valid";
    case ESP_OTA_IMG_NEW: return "New";
    default: return "Undefined";
    }
}

static esp_err_t status_get(httpd_req_t *req)
{
    char *buf = malloc(STATUS_BUF);
    if (!buf) return httpd_resp_send_500(req);
    int active = mf_logic_active_slot();
    mf_slot_meta_t a = mf_logic_slot_meta(0), b = mf_logic_slot_meta(1);
    uint8_t id[32];
    char id_hex[65] = ""; /* the base of a delta; empty: send the whole update */
    if (mf_ota_firmware_id(id)) {
        for (int i = 0; i < 32; i++) snprintf(id_hex + 2 * i, 3, "%02x", id[i]);
    }
    size_t n = snprintf(buf, STATUS_BUF,
                        "{\"chip\":\"%s\",\"radio\":\"%s\",\"firmware\":\"%s\",\"idf\":\"%s\","
                        "\"firmware_id\":\"%s\",\"sw_ver\":%" PRIu32 ",\"max_ota_seq\":%" PRIu32 ",\"product_id\":%u,"
                        "\"running_partition\":\"%s\",\"firmware_state\":\"%s\",\"ota_cooldown_ms\":%" PRIu32 ","
                        "\"abi_version\":%" PRIu32 ",\"mquickjs_bc_version\":%u,\"stdlib_fingerprint\":\"%s\","
                        "\"active_slot\":%s,\"bundle_seq\":%" PRIu64 ",\"dev_key\":%s,"
                        "\"slots\":[{\"name\":\"logic_a\",\"state\":\"%s\",\"bundle_seq\":%" PRIu64
                        ",\"boot_attempts\":%u,\"bound_ota\":%u},{\"name\":\"logic_b\",\"state\":\"%s\",\"bundle_seq\":%" PRIu64
                        ",\"boot_attempts\":%u,\"bound_ota\":%u}],"
                        "\"features\":[" MF_FEATURES "],\"linked_cluster_mask\":%" PRIu32 ",\"linked_clusters\":[",
                        CONFIG_IDF_TARGET, MF_RADIO, esp_app_get_description()->version, esp_get_idf_version(),
                        id_hex, mf_ota_get_sw_ver(), mf_ota_get_max_seq(), mf_ota_get_product_id(),
                        esp_ota_get_running_partition()->label, fw_state_name(), mf_ota_cooldown_ms(),
                        (uint32_t)MF_LOGIC_ABI_VERSION, MF_MQJS_BC_VERSION, MF_STDLIB_FINGERPRINT_HEX,
                        active == 0 ? "\"logic_a\"" : active == 1 ? "\"logic_b\"" : "null",
                        active >= 0 ? mf_logic_slot_meta(active).bundle_seq : 0,
                        mf_logic_using_dev_key() ? "true" : "false", mf_logic_state_name(a.state), a.bundle_seq,
                        a.boot_attempts, a.bound_ota, mf_logic_state_name(b.state), b.bundle_seq, b.boot_attempts,
                        b.bound_ota, mf_core_linked_cluster_mask());
    uint32_t count = mf_core_cluster_count();
    for (uint32_t i = 0; i < count && n < STATUS_BUF; i++) {
        const mf_cluster_reg_t *r = mf_core_cluster_at(i);
        n += snprintf(buf + n, STATUS_BUF - n, "%s{\"id\":%" PRIu32 ",\"name\":\"%s\"}", i ? "," : "", r->cluster_id,
                      r->name ? r->name : "");
    }
    if (n < STATUS_BUF)
        n += snprintf(buf + n, STATUS_BUF - n, "],\"free_heap\":%" PRIu32 ",\"min_free_heap\":%" PRIu32
                      ",\"free_internal\":%u,", esp_get_free_heap_size(), esp_get_minimum_free_heap_size(),
                      (unsigned)heap_caps_get_free_size(MALLOC_CAP_INTERNAL));
    if (n < STATUS_BUF && s_hooks.status_extra) n += s_hooks.status_extra(buf + n, STATUS_BUF - n);
    if (n < STATUS_BUF) snprintf(buf + n, STATUS_BUF - n, "\"uptime_ms\":%" PRId64 "}", esp_timer_get_time() / 1000);
    esp_err_t err = send_json(req, "200 OK", buf);
    free(buf);
    return err;
}

/* POST /api/ota: body = signed MFFW or MFOT payload, or one as a delta (MFD1) */
static esp_err_t ota_post(httpd_req_t *req)
{
    const char *err = NULL;
    size_t total = req->content_len;
    esp_err_t e = mf_ota_begin(MF_OTA_SRC_HTTP, total, &err);
    if (e != ESP_OK) {
        const char *st = mf_ota_cooldown_ms() ? "429 Too Many Requests"
                         : e == ESP_ERR_INVALID_STATE ? "409 Conflict"
                                                      : "400 Bad Request";
        return send_error(req, st, err);
    }

    char chunk[1024];
    size_t off = 0;
    int timeouts = 0;
    while (off < total) {
        size_t want = total - off < sizeof(chunk) ? total - off : sizeof(chunk);
        int got = httpd_req_recv(req, chunk, want);
        if (got == HTTPD_SOCK_ERR_TIMEOUT && ++timeouts < 5) continue;
        if (got <= 0) {
            mf_ota_abort_src(MF_OTA_SRC_HTTP);
            return send_error(req, "400 Bad Request", "connection closed before the full payload was received");
        }
        off += got;
        for (size_t done = 0;;) {
            size_t used;
            bool more;
            if (mf_ota_write(chunk + done, got - done, &used, &more, &err) != ESP_OK)
                return send_error(req, "400 Bad Request", err);
            done += used;
            if (!more) break;
            vTaskDelay(1);
        }
    }

    mf_ota_result_t res;
    if (mf_ota_finalize(&res, &err) != ESP_OK) return send_error(req, "400 Bad Request", err);
    char msg[160] = "";
    if (mf_ota_apply(&res, msg, sizeof(msg)) != ESP_OK)
        return send_error(req, "400 Bad Request", msg[0] ? msg : "apply failed");

    char body[256];
    snprintf(body, sizeof(body),
             "{\"ok\":true,\"kind\":\"%s\",\"ota_seq\":%" PRIu32 ",\"sw_ver\":%" PRIu32 ",\"bytes\":%u,\"slot\":%s,"
             "\"delta\":%s,\"reboot\":true}",
             mf_ota_kind_name(res.kind), res.ota_seq, mf_ota_get_sw_ver(), (unsigned)res.bytes,
             res.logic_slot == 0 ? "\"logic_a\"" : res.logic_slot == 1 ? "\"logic_b\"" : "null",
             res.delta ? "true" : "false");
    ESP_LOGI(TAG, "POST %s accepted: %s", req->uri, body);
    return send_json(req, "200 OK", body);
}

esp_err_t mf_logic_http_start(const mf_logic_http_hooks_t *hooks)
{
    if (s_server) return ESP_OK;
    s_hooks = *hooks;
    httpd_config_t cfg = HTTPD_DEFAULT_CONFIG();
    cfg.server_port = CONFIG_MF_LOGIC_HTTP_PORT;
    cfg.ctrl_port = CONFIG_MF_LOGIC_HTTP_PORT + 1;
    cfg.stack_size = 8192; /* Ed25519 verification runs on the server task */
    cfg.max_uri_handlers = 4;
    cfg.max_open_sockets = 3;
    cfg.lru_purge_enable = true;
    cfg.recv_wait_timeout = 10;
    cfg.uri_match_fn = httpd_uri_match_wildcard;
    esp_err_t err = httpd_start(&s_server, &cfg);
    if (err != ESP_OK) return err;
    static const httpd_uri_t status = {.uri = "/api/status", .method = HTTP_GET, .handler = status_get};
    static const httpd_uri_t ota = {.uri = "/api/ota", .method = HTTP_POST, .handler = ota_post};
    static const httpd_uri_t preflight = {.uri = "/api/*", .method = HTTP_OPTIONS, .handler = options_any};
    httpd_register_uri_handler(s_server, &status);
    httpd_register_uri_handler(s_server, &ota);
    httpd_register_uri_handler(s_server, &preflight);
    ESP_LOGI(TAG, "listening on :%d (GET /api/status, POST /api/ota, CORS)", cfg.server_port);
    return ESP_OK;
}

#else /* !CONFIG_MF_LOGIC_HTTP_ENABLE */

esp_err_t mf_logic_http_start(const mf_logic_http_hooks_t *hooks)
{
    (void)hooks;
    return ESP_ERR_NOT_SUPPORTED;
}

#endif
