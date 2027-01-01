#include "idf.h"

#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

#define SLOT_SIZE 0x10000
#define MAX_KEYS  48

typedef struct {
    char name[32]; /* namespace/key, "" = free */
    uint8_t value[32];
    size_t len;
} entry_t;

static struct {
    entry_t nvs[MAX_KEYS];
    uint8_t logic[2][SLOT_SIZE];
    uint8_t ota[2][IDF_OTA_SIZE];
    int boot;
    esp_ota_img_states_t state[2];
} *s_flash;
static esp_partition_t s_logic[2];
static esp_partition_t s_ota[2];
static size_t s_written;
static int s_next_boot = -1; /* of this boot, for the next one */
static esp_reset_reason_t s_reset;

void idf_erase_all(void)
{
    if (!s_flash) s_flash = mmap(NULL, sizeof(*s_flash), PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANON, -1, 0);
    if (s_flash == MAP_FAILED) _exit(2);
    memset(s_flash->nvs, 0, sizeof(s_flash->nvs));
    memset(s_flash->logic, 0xFF, sizeof(s_flash->logic));
    memset(s_flash->ota, 0xFF, sizeof(s_flash->ota));
    s_flash->boot = 0;
    s_flash->state[0] = s_flash->state[1] = ESP_OTA_IMG_UNDEFINED;
    for (int i = 0; i < 2; i++) {
        s_ota[i] = (esp_partition_t){.subtype = i ? ESP_PARTITION_SUBTYPE_APP_OTA_1 : ESP_PARTITION_SUBTYPE_APP_OTA_0,
                                     .size = IDF_OTA_SIZE,
                                     .label = i ? "ota_1" : "ota_0",
                                     .data = s_flash->ota[i]};
        s_logic[i] = (esp_partition_t){.size = SLOT_SIZE, .label = i ? "logic_b" : "logic_a", .data = s_flash->logic[i]};
    }
}

uint8_t *idf_ota(int i)
{
    return s_flash->ota[i];
}

int idf_boot(esp_reset_reason_t why, int (*app)(void))
{
    esp_ota_img_states_t *state = &s_flash->state[s_flash->boot];
    if (*state == ESP_OTA_IMG_NEW) {
        *state = ESP_OTA_IMG_PENDING_VERIFY;
    } else if (*state == ESP_OTA_IMG_PENDING_VERIFY) {
        *state = ESP_OTA_IMG_ABORTED;
        s_flash->boot = 1 - s_flash->boot;
    }
    fflush(NULL);
    pid_t pid = fork();
    if (pid == 0) {
        s_reset = why;
        int failures = app();
        if (s_next_boot >= 0) {
            s_flash->boot = s_next_boot;
            s_flash->state[s_next_boot] = ESP_OTA_IMG_NEW;
        }
        fflush(NULL);
        _exit(failures ? 1 : 0);
    }
    int status = 0;
    if (pid < 0 || waitpid(pid, &status, 0) != pid || !WIFEXITED(status)) return -1;
    return WEXITSTATUS(status);
}

static entry_t *find(nvs_handle_t ns, const char *key, bool create)
{
    char name[sizeof(((entry_t *)0)->name)];
    snprintf(name, sizeof(name), "%s/%s", ns, key);
    entry_t *unused = NULL;
    for (int i = 0; i < MAX_KEYS; i++) {
        entry_t *e = &s_flash->nvs[i];
        if (!strcmp(e->name, name)) return e;
        if (!e->name[0] && !unused) unused = e;
    }
    if (!create || !unused) return NULL;
    strcpy(unused->name, name);
    return unused;
}

esp_err_t nvs_open(const char *ns, nvs_open_mode_t mode, nvs_handle_t *h)
{
    (void)mode;
    *h = ns;
    return ESP_OK;
}

esp_err_t nvs_open_from_partition(const char *part, const char *ns, nvs_open_mode_t mode, nvs_handle_t *h)
{
    (void)part;
    return nvs_open(ns, mode, h);
}

esp_err_t nvs_get(nvs_handle_t h, const char *key, void *v, size_t len)
{
    entry_t *e = find(h, key, false);
    if (!e || e->len != len) return ESP_ERR_NVS_NOT_FOUND;
    memcpy(v, e->value, len);
    return ESP_OK;
}

esp_err_t nvs_set(nvs_handle_t h, const char *key, const void *v, size_t len)
{
    entry_t *e = strlen(key) <= 15 && len <= sizeof(e->value) ? find(h, key, true) : NULL;
    if (!e) return ESP_FAIL;
    memcpy(e->value, v, len);
    e->len = len;
    return ESP_OK;
}

esp_err_t nvs_erase_key(nvs_handle_t h, const char *key)
{
    entry_t *e = find(h, key, false);
    if (!e) return ESP_ERR_NVS_NOT_FOUND;
    memset(e, 0, sizeof(*e));
    return ESP_OK;
}

const esp_partition_t *esp_partition_find_first(esp_partition_type_t type, esp_partition_subtype_t sub, const char *label)
{
    (void)type, (void)sub;
    return !strcmp(label, "logic_a") ? &s_logic[0] : !strcmp(label, "logic_b") ? &s_logic[1] : NULL;
}

esp_err_t esp_partition_read(const esp_partition_t *p, size_t off, void *dst, size_t len)
{
    memcpy(dst, p->data + off, len);
    return ESP_OK;
}

esp_err_t esp_partition_write(const esp_partition_t *p, size_t off, const void *src, size_t len)
{
    for (size_t i = 0; i < len; i++) p->data[off + i] &= ((const uint8_t *)src)[i]; /* like NOR flash */
    return ESP_OK;
}

esp_err_t esp_partition_erase_range(const esp_partition_t *p, size_t off, size_t len)
{
    memset(p->data + off, 0xFF, len);
    return ESP_OK;
}

esp_err_t esp_partition_mmap(const esp_partition_t *p, size_t off, size_t len, int mem, const void **ptr,
                             esp_partition_mmap_handle_t *h)
{
    (void)len, (void)mem;
    *ptr = p->data + off;
    *h = 1;
    return ESP_OK;
}

const esp_partition_t *esp_ota_get_running_partition(void)
{
    return &s_ota[s_flash->boot];
}

const esp_partition_t *esp_ota_get_next_update_partition(const esp_partition_t *from)
{
    (void)from;
    return &s_ota[1 - s_flash->boot];
}

esp_err_t esp_ota_get_state_partition(const esp_partition_t *p, esp_ota_img_states_t *state)
{
    *state = s_flash->state[p - s_ota];
    return ESP_OK;
}

esp_err_t esp_ota_begin(const esp_partition_t *p, size_t size, esp_ota_handle_t *h)
{
    (void)size;
    *h = (int)(p - s_ota);
    s_written = 0;
    return ESP_OK;
}

esp_err_t esp_ota_write(esp_ota_handle_t h, const void *data, size_t len)
{
    if (len > IDF_OTA_SIZE - s_written) return ESP_FAIL;
    memcpy(s_flash->ota[h] + s_written, data, len); /* erases by itself */
    s_written += len;
    return ESP_OK;
}

esp_err_t esp_ota_end(esp_ota_handle_t h)
{
    return s_flash->ota[h][0] == 0xE9 ? ESP_OK : ESP_FAIL;
}

esp_err_t esp_ota_abort(esp_ota_handle_t h)
{
    (void)h;
    return ESP_OK;
}

esp_err_t esp_ota_set_boot_partition(const esp_partition_t *p)
{
    s_next_boot = (int)(p - s_ota);
    return ESP_OK;
}

esp_err_t esp_ota_mark_app_valid_cancel_rollback(void)
{
    s_flash->state[s_flash->boot] = ESP_OTA_IMG_VALID;
    return ESP_OK;
}

esp_reset_reason_t esp_reset_reason(void) { return s_reset; }
void esp_restart(void) { _exit(0); }
