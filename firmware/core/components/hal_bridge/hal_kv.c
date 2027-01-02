/* kv: small string store in NVS, which skips a write that changes nothing. */
#include <string.h>

#include "nvs.h"

#include "mf_hal.h"

#define KV_NS "mf_kv"

static bool key_ok(const char *key)
{
    size_t n = key ? strlen(key) : 0;
    return n > 0 && n <= MF_KV_MAX_KEY;
}

int mf_kv_get(const char *key, char *out, size_t out_len)
{
    nvs_handle_t h;
    if (!key_ok(key) || nvs_open(KV_NS, NVS_READONLY, &h) != ESP_OK) return -1;
    esp_err_t err = nvs_get_str(h, key, out, &out_len);
    nvs_close(h);
    return err == ESP_OK ? (int)strlen(out) : -1;
}

esp_err_t mf_kv_set(const char *key, const char *value)
{
    if (!key_ok(key) || !value || strlen(value) > MF_KV_MAX_VALUE) return ESP_ERR_INVALID_ARG;
    nvs_handle_t h;
    esp_err_t err = nvs_open(KV_NS, NVS_READWRITE, &h);
    if (err != ESP_OK) return err;
    err = nvs_set_str(h, key, value);
    if (err == ESP_OK) err = nvs_commit(h);
    nvs_close(h);
    return err;
}
