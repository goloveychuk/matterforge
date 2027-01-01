/* NVS and events of own_fabric.h. Everything runs on the CHIP task. */
#include <inttypes.h>

#include <app/server/Dnssd.h>
#include <app/server/Server.h>
#include <esp_log.h>
#include <esp_matter.h>
#include <lib/support/ScopedMemoryBuffer.h>
#include <nvs.h>
#include <nvs_flash.h>
#include <platform/CHIPDeviceLayer.h>

#include "mf_core.h"
#include "own_fabric.h"

static const char *TAG = "mf_fabric";

#define FCTRY     "fctry"
#define FCTRY_NS  "mf"
#define FCTRY_KEY "fabric"
#define NS        "mf_fabric"

using namespace chip;

/* Empty if the board was flashed without a membership */
static size_t load_identity(Platform::ScopedMemoryBuffer<uint8_t> &blob)
{
    nvs_handle_t h;
    size_t len = 0;
    (void)nvs_flash_init_partition(FCTRY);
    if (nvs_open_from_partition(FCTRY, FCTRY_NS, NVS_READONLY, &h) != ESP_OK) return 0;
    if (nvs_get_blob(h, FCTRY_KEY, nullptr, &len) != ESP_OK || !blob.Alloc(len) ||
        nvs_get_blob(h, FCTRY_KEY, blob.Get(), &len) != ESP_OK)
        len = 0;
    nvs_close(h);
    return len;
}

static void erase_identity(void)
{
    nvs_handle_t h;
    esp_err_t err = nvs_open_from_partition(FCTRY, FCTRY_NS, NVS_READWRITE, &h);
    if (err == ESP_OK) {
        err = nvs_erase_key(h, FCTRY_KEY);
        if (err == ESP_OK) err = nvs_commit(h);
        nvs_close(h);
    }
    if (err != ESP_OK) ESP_LOGE(TAG, "cannot erase the membership: %s", esp_err_to_name(err));
}

static uint64_t load_joined(void)
{
    nvs_handle_t h;
    uint64_t joined = 0;
    if (nvs_open(NS, NVS_READONLY, &h) != ESP_OK) return 0;
    nvs_get_u64(h, "joined", &joined);
    nvs_close(h);
    return joined;
}

static void store_joined(uint64_t joined)
{
    nvs_handle_t h;
    if (nvs_open(NS, NVS_READWRITE, &h) != ESP_OK) return;
    nvs_set_u64(h, "joined", joined);
    nvs_commit(h);
    nvs_close(h);
}

static void settle(System::Layer *, void *)
{
    Platform::ScopedMemoryBuffer<uint8_t> blob;
    size_t len = load_identity(blob);
    if (!len) return;
    own_fabric::Identity id;
    CHIP_ERROR err = id.Parse(ByteSpan(blob.Get(), len));
    if (err != CHIP_NO_ERROR) {
        ESP_LOGE(TAG, "the membership is damaged: %" CHIP_ERROR_FORMAT, err.Format());
        return;
    }

    auto &server = Server::GetInstance();
    if (!server.GetFailSafeContext().IsFailSafeFullyDisarmed()) { /* another app is pairing right now */
        (void)DeviceLayer::SystemLayer().StartTimer(System::Clock::Seconds16(60), settle, nullptr);
        return;
    }
    const own_fabric::Stack stack = {server.GetFabricTable(), *server.GetOperationalKeystore(),
                                     *server.GetGroupDataProvider(), server.GetAccessControl()};
    const uint64_t before = load_joined();
    NodeId joined = before;
    own_fabric::Result result;
    err = own_fabric::Settle(stack, id, joined, result);
    /* The key goes first: after a power cut in between, this runs again */
    if (result == own_fabric::Result::kLeft) erase_identity();
    if (joined != before) store_joined(joined);
    if (err != CHIP_NO_ERROR) {
        ESP_LOGE(TAG, "cannot join the MatterForge fabric: %" CHIP_ERROR_FORMAT, err.Format());
    } else if (result == own_fabric::Result::kAdded) {
        ESP_LOGW(TAG, "joined the MatterForge fabric as node %" PRIu64, joined);
        /* Without a network yet, CHIP announces it when there is one */
        (void)app::DnssdServer::Instance().AdvertiseOperational();
    } else if (result == own_fabric::Result::kLeft) {
        ESP_LOGW(TAG, "removed from the MatterForge fabric: its key is erased");
    }
}

void own_fabric_start(void)
{
    (void)DeviceLayer::PlatformMgr().ScheduleWork([](intptr_t) { settle(nullptr, nullptr); });
}

void own_fabric_event(uint16_t type)
{
    if (type == DeviceLayer::DeviceEventType::kCommissioningComplete || type == DeviceLayer::DeviceEventType::kFabricRemoved)
        settle(nullptr, nullptr);
}
