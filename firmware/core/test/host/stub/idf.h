/* The part of ESP-IDF that mf_ota.c and logic_slots.c use, on memory that outlives a simulated reboot (idf.c). The stub
 * headers with IDF names only include this one. */
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "esp_err.h"

#define CONFIG_MF_LOGIC_MAX_BOOT_ATTEMPTS 3
#define CONFIG_MF_VM_BC_MAX_SIZE          0x8000
#define CONFIG_IDF_FIRMWARE_CHIP_ID       0x000D

__attribute__((format(printf, 2, 3))) static inline void idf_log(const char *tag, const char *fmt, ...)
{
    (void)tag, (void)fmt;
}
#define ESP_LOGI idf_log
#define ESP_LOGW idf_log
#define ESP_LOGE idf_log

/* NVS */
#define ESP_ERR_NVS_NOT_INITIALIZED   0x1101
#define ESP_ERR_NVS_NOT_FOUND         0x1102
#define ESP_ERR_NVS_NO_FREE_PAGES     0x110d
#define ESP_ERR_NVS_PART_NOT_FOUND    0x110f
#define ESP_ERR_NVS_NEW_VERSION_FOUND 0x1110
typedef const char *nvs_handle_t;
typedef enum { NVS_READONLY, NVS_READWRITE } nvs_open_mode_t;
esp_err_t nvs_open(const char *ns, nvs_open_mode_t mode, nvs_handle_t *h);
esp_err_t nvs_open_from_partition(const char *part, const char *ns, nvs_open_mode_t mode, nvs_handle_t *h);
esp_err_t nvs_get(nvs_handle_t h, const char *key, void *v, size_t len);
esp_err_t nvs_set(nvs_handle_t h, const char *key, const void *v, size_t len);
esp_err_t nvs_erase_key(nvs_handle_t h, const char *key);
#define NVS_TYPE(name, type)                                                                                       \
    static inline esp_err_t nvs_get_##name(nvs_handle_t h, const char *k, type *v) { return nvs_get(h, k, v, sizeof(*v)); } \
    static inline esp_err_t nvs_set_##name(nvs_handle_t h, const char *k, type v) { return nvs_set(h, k, &v, sizeof(v)); }
NVS_TYPE(u8, uint8_t)
NVS_TYPE(i8, int8_t)
NVS_TYPE(u16, uint16_t)
NVS_TYPE(u32, uint32_t)
NVS_TYPE(u64, uint64_t)
static inline esp_err_t nvs_get_blob(nvs_handle_t h, const char *k, void *v, size_t *len) { return nvs_get(h, k, v, *len); }
static inline esp_err_t nvs_commit(nvs_handle_t h) { return h ? ESP_OK : ESP_FAIL; }
static inline void nvs_close(nvs_handle_t h) { (void)h; }
static inline esp_err_t nvs_flash_init_partition(const char *part) { return part ? ESP_OK : ESP_FAIL; }

/* Partitions */
typedef enum { ESP_PARTITION_TYPE_APP, ESP_PARTITION_TYPE_DATA } esp_partition_type_t;
typedef enum {
    ESP_PARTITION_SUBTYPE_DATA_OTA = 0x00,
    ESP_PARTITION_SUBTYPE_APP_OTA_0 = 0x10,
    ESP_PARTITION_SUBTYPE_APP_OTA_1 = 0x11
} esp_partition_subtype_t;
typedef struct {
    esp_partition_subtype_t subtype;
    size_t size;
    const char *label;
    uint8_t *data;
} esp_partition_t;
typedef int esp_partition_mmap_handle_t;
#define ESP_PARTITION_MMAP_DATA 0
const esp_partition_t *esp_partition_find_first(esp_partition_type_t type, esp_partition_subtype_t sub, const char *label);
esp_err_t esp_partition_read(const esp_partition_t *p, size_t off, void *dst, size_t len);
esp_err_t esp_partition_write(const esp_partition_t *p, size_t off, const void *src, size_t len);
esp_err_t esp_partition_erase_range(const esp_partition_t *p, size_t off, size_t len);
esp_err_t esp_partition_mmap(const esp_partition_t *p, size_t off, size_t len, int mem, const void **ptr,
                             esp_partition_mmap_handle_t *h);
static inline void esp_partition_munmap(esp_partition_mmap_handle_t h) { (void)h; }

/* Firmware images */
typedef int esp_ota_handle_t;
typedef enum {
    ESP_OTA_IMG_NEW,
    ESP_OTA_IMG_PENDING_VERIFY,
    ESP_OTA_IMG_VALID,
    ESP_OTA_IMG_INVALID,
    ESP_OTA_IMG_ABORTED,
    ESP_OTA_IMG_UNDEFINED = 0xFFFFFFFFU
} esp_ota_img_states_t;
typedef struct {
    uint32_t ota_seq;
    uint8_t seq_label[20];
    uint32_t ota_state;
    uint32_t crc;
} esp_ota_select_entry_t;
#define OTA_WITH_SEQUENTIAL_WRITES 0
const esp_partition_t *esp_ota_get_running_partition(void);
const esp_partition_t *esp_ota_get_next_update_partition(const esp_partition_t *from);
esp_err_t esp_ota_get_state_partition(const esp_partition_t *p, esp_ota_img_states_t *state);
esp_err_t esp_ota_begin(const esp_partition_t *p, size_t size, esp_ota_handle_t *h);
esp_err_t esp_ota_write(esp_ota_handle_t h, const void *data, size_t len);
esp_err_t esp_ota_end(esp_ota_handle_t h);
esp_err_t esp_ota_abort(esp_ota_handle_t h);
esp_err_t esp_ota_set_boot_partition(const esp_partition_t *p);
esp_err_t esp_ota_mark_app_valid_cancel_rollback(void);

/* System */
typedef enum { ESP_RST_SW, ESP_RST_PANIC, ESP_RST_INT_WDT, ESP_RST_TASK_WDT, ESP_RST_WDT } esp_reset_reason_t;
esp_reset_reason_t esp_reset_reason(void);
void esp_restart(void);
static inline const char *esp_err_to_name(esp_err_t e) { return e ? "error" : "ok"; }
typedef void *esp_timer_handle_t;
typedef struct {
    void (*callback)(void *);
    const char *name;
} esp_timer_create_args_t;
static inline int64_t esp_timer_get_time(void) { return 0; }
static inline esp_err_t esp_timer_create(const esp_timer_create_args_t *a, esp_timer_handle_t *t) { (void)t; return a ? ESP_OK : ESP_FAIL; }
static inline esp_err_t esp_timer_start_once(esp_timer_handle_t t, uint64_t us) { (void)t; (void)us; return ESP_OK; }
typedef void *SemaphoreHandle_t;
#define portMAX_DELAY 0
static inline SemaphoreHandle_t xSemaphoreCreateMutex(void) { return (void *)1; }
#define xSemaphoreTake(m, wait) ((void)(m))
#define xSemaphoreGive(m)       ((void)(m))

/* The test's side: a boot is a child process, so everything but flash and NVS starts anew. Returns its exit status. Like
 * the bootloader, it goes back to the other image if a new one was not confirmed in its first boot, and gives an image that
 * it finds with an empty otadata the number 1 and the state "valid" before that starts. */
#define IDF_OTA_SIZE 0x40000
void idf_erase_all(void);
uint8_t *idf_ota(int i); /* the flash of ota_0 / ota_1 */
/* Like a flash over USB: firmware to ota_0, logic to logic_a, and an empty otadata. The rest stays, also NVS. */
void idf_flash_usb(const void *firmware, size_t firmware_len, const void *logic, size_t logic_len);
int idf_boot(esp_reset_reason_t why, int (*app)(void));
