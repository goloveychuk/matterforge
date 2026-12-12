/* HTTP push endpoint: GET /api/status, POST /api/logic (stream logic.lbc into the inactive slot + live reload). */
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "esp_app_desc.h"
#include "esp_heap_caps.h"
#include "esp_http_server.h"
#include "esp_log.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "sdkconfig.h"

#include "mf_logic.h"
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

static mf_logic_http_hooks_t s_hooks;
static httpd_handle_t s_server;
static bool s_reboot_pending; /* the active slot is no longer the running one until the restart */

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

static esp_err_t send_json(httpd_req_t *req, const char *status, const char *body)
{
    httpd_resp_set_status(req, status);
    httpd_resp_set_type(req, "application/json");
    return httpd_resp_sendstr(req, body);
}

static esp_err_t send_error(httpd_req_t *req, const char *msg)
{
    char esc[200], body[256];
    json_escape(esc, sizeof(esc), msg);
    snprintf(body, sizeof(body), "{\"ok\":false,\"error\":\"%s\"}", esc);
    ESP_LOGW(TAG, "POST /api/logic rejected: %s", msg);
    return send_json(req, "400 Bad Request", body);
}

static esp_err_t status_get(httpd_req_t *req)
{
    char *buf = malloc(1024);
    if (!buf) return httpd_resp_send_500(req);
    int active = mf_logic_active_slot();
    mf_slot_meta_t a = mf_logic_slot_meta(0), b = mf_logic_slot_meta(1);
    size_t n = snprintf(buf, 1024,
                        "{\"chip\":\"%s\",\"radio\":\"%s\",\"firmware\":\"%s\",\"idf\":\"%s\","
                        "\"abi_version\":%" PRIu32 ",\"mquickjs_bc_version\":%u,\"stdlib_fingerprint\":\"%s\","
                        "\"active_slot\":%s,\"bundle_seq\":%" PRIu64 ",\"dev_key\":%s,"
                        "\"slots\":[{\"name\":\"logic_a\",\"state\":\"%s\",\"bundle_seq\":%" PRIu64
                        ",\"boot_attempts\":%u},{\"name\":\"logic_b\",\"state\":\"%s\",\"bundle_seq\":%" PRIu64
                        ",\"boot_attempts\":%u}],"
                        "\"free_heap\":%" PRIu32 ",\"min_free_heap\":%" PRIu32 ",\"free_internal\":%u,",
                        CONFIG_IDF_TARGET, MF_RADIO, esp_app_get_description()->version, esp_get_idf_version(),
                        (uint32_t)MF_LOGIC_ABI_VERSION, MF_MQJS_BC_VERSION, MF_STDLIB_FINGERPRINT_HEX,
                        active == 0 ? "\"logic_a\"" : active == 1 ? "\"logic_b\"" : "null",
                        active >= 0 ? mf_logic_slot_meta(active).bundle_seq : 0,
                        mf_logic_using_dev_key() ? "true" : "false", mf_logic_state_name(a.state), a.bundle_seq,
                        a.boot_attempts, mf_logic_state_name(b.state), b.bundle_seq, b.boot_attempts,
                        esp_get_free_heap_size(), esp_get_minimum_free_heap_size(),
                        (unsigned)heap_caps_get_free_size(MALLOC_CAP_INTERNAL));
    if (n < 1024 && s_hooks.status_extra) n += s_hooks.status_extra(buf + n, 1024 - n);
    if (n < 1024) snprintf(buf + n, 1024 - n, "\"uptime_ms\":%" PRId64 "}", esp_timer_get_time() / 1000);
    esp_err_t err = send_json(req, "200 OK", buf);
    free(buf);
    return err;
}

static void restart_cb(void *arg)
{
    esp_restart();
}

static esp_err_t logic_post(httpd_req_t *req)
{
    const char *err = NULL;
    int slot;
    size_t total = req->content_len;
    if (s_reboot_pending) return send_error(req, "a reboot is pending to activate the previous bundle");
    if (mf_logic_upload_begin(total, &slot, &err) != ESP_OK) return send_error(req, err);

    char chunk[1024];
    size_t off = 0;
    int timeouts = 0;
    while (off < total) {
        size_t want = total - off < sizeof(chunk) ? total - off : sizeof(chunk);
        int got = httpd_req_recv(req, chunk, want);
        if (got == HTTPD_SOCK_ERR_TIMEOUT && ++timeouts < 5) continue;
        if (got <= 0) {
            mf_logic_set_state(slot, MF_SLOT_INVALID);
            return send_error(req, "connection closed before the full bundle was received");
        }
        if (mf_logic_upload_write(slot, off, chunk, got) != ESP_OK) {
            mf_logic_set_state(slot, MF_SLOT_INVALID);
            return send_error(req, "flash write failed");
        }
        off += got;
    }

    mf_logic_view_t view;
    if (mf_logic_upload_commit(slot, &view, &err) != ESP_OK) {
        mf_logic_set_state(slot, MF_SLOT_INVALID);
        return send_error(req, err);
    }

    char msg[160] = "";
    bool reboot = false;
    if (!s_hooks.apply_slot || s_hooks.apply_slot(slot, &view, &reboot, msg, sizeof(msg)) != ESP_OK) {
        mf_logic_set_state(slot, MF_SLOT_INVALID);
        mf_logic_unmap(slot);
        return send_error(req, msg[0] ? msg : "live reload failed");
    }

    char body[192];
    snprintf(body, sizeof(body),
             "{\"ok\":true,\"slot\":\"%s\",\"bundle_seq\":%" PRIu64 ",\"bytes\":%u,\"reboot\":%s}",
             slot == 0 ? "logic_a" : "logic_b", view.bundle_seq, (unsigned)total, reboot ? "true" : "false");
    ESP_LOGI(TAG, "POST /api/logic accepted: %s", body);
    send_json(req, "200 OK", body);
    if (reboot) {
        static esp_timer_handle_t t;
        s_reboot_pending = true;
        const esp_timer_create_args_t args = {.callback = restart_cb, .name = "mf_reboot"};
        if (!t && esp_timer_create(&args, &t) == ESP_OK) esp_timer_start_once(t, 500 * 1000);
    }
    return ESP_OK;
}

esp_err_t mf_logic_http_start(const mf_logic_http_hooks_t *hooks)
{
#if CONFIG_MF_LOGIC_HTTP_ENABLE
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
    esp_err_t err = httpd_start(&s_server, &cfg);
    if (err != ESP_OK) return err;
    static const httpd_uri_t status = {.uri = "/api/status", .method = HTTP_GET, .handler = status_get};
    static const httpd_uri_t logic = {.uri = "/api/logic", .method = HTTP_POST, .handler = logic_post};
    httpd_register_uri_handler(s_server, &status);
    httpd_register_uri_handler(s_server, &logic);
    ESP_LOGI(TAG, "push endpoint listening on :%d (GET /api/status, POST /api/logic)", cfg.server_port);
    return ESP_OK;
#else
    (void)hooks;
    return ESP_ERR_NOT_SUPPORTED;
#endif
}
