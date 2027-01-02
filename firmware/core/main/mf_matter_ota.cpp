/*
 * Matter side of the unified OTA engine:
 *
 *   MfConfigurationManager  BasicInformation SoftwareVersion(String) = mf_ota sw_ver (NVS mf_ota/sw_ver, never 0),
 *                           so every update advances the version DefaultOTARequestor reports. After a USB flash it is
 *                           the bundle_seq of the logic, known once vm_task_start() returns.
 *   MfOtaImageProcessor     strips the CSA 0x1BEEF11E header (OTAImageHeaderParser), checks PayloadSize + SHA-256
 *                           ImageDigest, and streams the payload into mf_ota_begin/write/finalize/apply. Unlike the
 *                           stock ESP32 OTAImageProcessorImpl it never writes an unsigned 0xE9 image.
 *   MfDeviceInstanceInfoProvider  BasicInformation VendorName = "MatterForge", ProductName = fctry mf/product_name
 *                           (the defineDevice name). VendorID/ProductID stay CONFIG_DEVICE_VENDOR_ID/PRODUCT_ID: they
 *                           must match the DAC / Certification Declaration, unlike the per-project fctry
 *                           mf/product_id, which only guards the mf_ota envelopes.
 *
 * mf_matter_ota_init() must run before node::create() and esp_matter::start().
 */
#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include <esp_log.h>
#include <esp_matter.h>
#include <esp_matter_ota.h>
#include <esp_matter_providers.h>
#include <mbedtls/sha256.h>
#include <nvs.h>
#include <nvs_flash.h>

#include <app/clusters/ota-requestor/BDXDownloader.h>
#include <app/clusters/ota-requestor/OTARequestorInterface.h>
#include <lib/core/OTAImageHeader.h>
#include <platform/CHIPDeviceLayer.h>
#include <platform/ESP32/ConfigurationManagerImpl.h>
#include <platform/OTAImageProcessor.h>
#include <platform/internal/GenericDeviceInstanceInfoProvider.ipp>

#include "mf_core.h"
#include "mf_ota.h"

static const char *TAG = "mf_matter_ota";

using namespace chip;
using namespace chip::DeviceLayer;

namespace {

class MfConfigurationManager : public ConfigurationManagerImpl {
public:
    CHIP_ERROR GetSoftwareVersion(uint32_t &softwareVer) override
    {
        softwareVer = mf_ota_get_sw_ver();
        return CHIP_NO_ERROR;
    }

    CHIP_ERROR GetSoftwareVersionString(char *buf, size_t bufSize) override
    {
        int n = snprintf(buf, bufSize, "%" PRIu32, mf_ota_get_sw_ver());
        return n > 0 && (size_t)n < bufSize ? CHIP_NO_ERROR : CHIP_ERROR_BUFFER_TOO_SMALL;
    }
};

constexpr char kVendorName[] = "MatterForge";
constexpr char kDefaultProductName[] = "MatterForge Device";

class MfDeviceInstanceInfoProvider : public Internal::GenericDeviceInstanceInfoProvider<Internal::ESP32Config> {
public:
    using GenericDeviceInstanceInfoProvider::GenericDeviceInstanceInfoProvider;

    void LoadFromFctry()
    {
        strcpy(mProductName, kDefaultProductName);
        (void)nvs_flash_init_partition("fctry");
        nvs_handle_t h = 0;
        if (nvs_open_from_partition("fctry", "mf", NVS_READONLY, &h) != ESP_OK) return;
        char name[sizeof(mProductName)];
        size_t len = sizeof(name);
        if (nvs_get_str(h, "product_name", name, &len) == ESP_OK && len > 1) memcpy(mProductName, name, len);
        nvs_close(h);
    }

    CHIP_ERROR GetVendorName(char *buf, size_t bufSize) override { return Copy(kVendorName, buf, bufSize); }
    CHIP_ERROR GetProductName(char *buf, size_t bufSize) override { return Copy(mProductName, buf, bufSize); }

private:
    static CHIP_ERROR Copy(const char *value, char *buf, size_t bufSize)
    {
        size_t n = strlen(value);
        if (n >= bufSize) return CHIP_ERROR_BUFFER_TOO_SMALL;
        memcpy(buf, value, n + 1);
        return CHIP_NO_ERROR;
    }

    /* Matter ProductName: at most 32 bytes + NUL; a longer fctry value fails nvs_get_str and keeps the default */
    char mProductName[33] = {};
};

MfConfigurationManager &config_mgr()
{
    static MfConfigurationManager sInstance;
    return sInstance;
}

} // namespace

#if CONFIG_ENABLE_OTA_REQUESTOR

/* Defined by esp_matter_ota.cpp; DefaultOTARequestor drives it and it feeds our processor */
extern chip::BDXDownloader gDownloader;

namespace {

void post_ota_state(OtaState state)
{
    ChipDeviceEvent ev;
    ev.Type = DeviceEventType::kOtaStateChanged;
    ev.OtaStateChanged.newState = state;
    if (PlatformMgr().PostEvent(&ev) != CHIP_NO_ERROR) ESP_LOGW(TAG, "cannot post OTA state %d", (int)state);
}

class MfOtaImageProcessor : public OTAImageProcessorInterface {
public:
    void SetOTADownloader(OTADownloader *downloader) { mDownloader = downloader; }

    CHIP_ERROR PrepareDownload() override { return Schedule(HandlePrepareDownload); }
    CHIP_ERROR Finalize() override { return Schedule(HandleFinalize); }
    CHIP_ERROR Apply() override { return Schedule(HandleApply); }
    CHIP_ERROR Abort() override { return Schedule(HandleAbort); }

    CHIP_ERROR ProcessBlock(ByteSpan &block) override
    {
        ReturnErrorOnFailure(SetBlock(block));
        return Schedule(HandleProcessBlock);
    }

    bool IsFirstImageRun() override
    {
        OTARequestorInterface *requestor = GetRequestorInstance();
        return requestor && requestor->GetCurrentUpdateState() == OTARequestorInterface::OTAUpdateStateEnum::kApplying;
    }

    CHIP_ERROR ConfirmCurrentImage() override
    {
        OTARequestorInterface *requestor = GetRequestorInstance();
        if (!requestor) return CHIP_ERROR_INTERNAL;
        /* sw_ver is the signed ota_seq of the applied update, restored by mf_ota after a rollback */
        return mf_ota_get_sw_ver() == requestor->GetTargetVersion() ? CHIP_NO_ERROR : CHIP_ERROR_INCORRECT_STATE;
    }

private:
    CHIP_ERROR Schedule(void (*fn)(intptr_t))
    {
        return PlatformMgr().ScheduleWork(fn, reinterpret_cast<intptr_t>(this));
    }

    CHIP_ERROR SetBlock(ByteSpan &block)
    {
        if (block.empty()) {
            ReleaseBlock();
            return CHIP_NO_ERROR;
        }
        if (mBlock.size() < block.size()) {
            ReleaseBlock();
            auto *p = static_cast<uint8_t *>(Platform::MemoryAlloc(block.size()));
            if (!p) return CHIP_ERROR_NO_MEMORY;
            mBlock = MutableByteSpan(p, block.size());
        }
        return CopySpanToMutableSpan(block, mBlock);
    }

    void ReleaseBlock()
    {
        if (mBlock.data()) Platform::MemoryFree(mBlock.data());
        mBlock = MutableByteSpan();
    }

    void Reset()
    {
        if (mSessionOpen) mf_ota_abort();
        if (mShaActive) mbedtls_sha256_free(&mSha);
        SystemLayer().CancelTimer(Unpack, this);
        mInput = ByteSpan();
        mUnpacking = mFinalizeWaits = mApplyWaits = false;
        mHeaderParser.Clear();
        ReleaseBlock();
        mSessionOpen = mShaActive = mFinalized = mSeqChecked = false;
        mPayloadSize = mPayloadDone = 0;
        mParams = OTAImageProgress();
    }

    /* Every rejection ends here. DefaultOTARequestor counts a download that we end, or an Apply() that fails later, as
     * no error and stays in Downloading / Applying, where it ignores announcements until its 6 h watchdog. */
    void Fail(OtaState state)
    {
        Reset();
        OTARequestorInterface *requestor = GetRequestorInstance();
        if (requestor) requestor->CancelImageUpdate();
        post_ota_state(state);
    }

    void Fail(CHIP_ERROR reason, const char *why)
    {
        ESP_LOGE(TAG, "Matter OTA download rejected: %s", why);
        if (mDownloader) (void)mDownloader->EndDownload(reason);
        Fail(kOtaDownloadFailed);
    }

    static void HandlePrepareDownload(intptr_t ctx)
    {
        auto *self = reinterpret_cast<MfOtaImageProcessor *>(ctx);
        if (!self->mDownloader) {
            ESP_LOGE(TAG, "no OTA downloader bound");
            return;
        }
        self->Reset();
        self->mHeaderParser.Init();
        (void)self->mDownloader->OnPreparedForDownload(CHIP_NO_ERROR);
        post_ota_state(kOtaDownloadInProgress);
    }

    static void HandleProcessBlock(intptr_t ctx)
    {
        auto *self = reinterpret_cast<MfOtaImageProcessor *>(ctx);
        if (!self->mDownloader) return;
        ByteSpan block(self->mBlock.data(), self->mBlock.size());
        const char *err = nullptr;

        if (self->mHeaderParser.IsInitialized()) {
            OTAImageHeader header;
            CHIP_ERROR e = self->mHeaderParser.AccumulateAndDecode(block, header);
            if (e == CHIP_ERROR_BUFFER_TOO_SMALL) {
                (void)self->mDownloader->FetchNextData();
                return;
            }
            if (e != CHIP_NO_ERROR) return self->Fail(e, "invalid Matter OTA (0x1BEEF11E) image header");
            if (header.mImageDigestType != OTAImageDigestType::kSha256 || header.mImageDigest.size() != 32)
                return self->Fail(CHIP_ERROR_INVALID_ARGUMENT, "only SHA-256 OTA image digests are supported");
            memcpy(self->mDigest, header.mImageDigest.data(), sizeof(self->mDigest));
            self->mPayloadSize = header.mPayloadSize;
            self->mCsaVersion = header.mSoftwareVersion;
            self->mParams.totalFileBytes = header.mPayloadSize;
            ESP_LOGI(TAG, "Matter OTA image: VID 0x%04x PID 0x%04x SoftwareVersion %" PRIu32 " payload %" PRIu64 " B",
                     header.mVendorId, header.mProductId, header.mSoftwareVersion, header.mPayloadSize);
            self->mHeaderParser.Clear();
            if (self->mPayloadSize > SIZE_MAX || mf_ota_begin((size_t)self->mPayloadSize, &err) != ESP_OK)
                return self->Fail(CHIP_ERROR_INCORRECT_STATE, err ? err : "payload too large");
            self->mSessionOpen = true;
            mbedtls_sha256_init(&self->mSha);
            mbedtls_sha256_starts(&self->mSha, 0);
            self->mShaActive = true;
        }

        if (!block.empty()) {
            if (!self->mSessionOpen || self->mPayloadDone + block.size() > self->mPayloadSize)
                return self->Fail(CHIP_ERROR_BUFFER_TOO_SMALL, "more data than the OTA header PayloadSize");
            mbedtls_sha256_update(&self->mSha, block.data(), block.size());
            self->mPayloadDone += block.size();
            self->mParams.downloadedBytes += block.size();
        }
        self->mInput = block;
        Unpack(nullptr, self);
    }

    /* One block of a delta can rebuild the whole firmware, which takes far longer than the CHIP task may be busy: it has
     * to acknowledge the block. So this comes back until the block is used up, and only then asks for the next one. */
    static void Unpack(System::Layer *, void *ctx)
    {
        auto *self = static_cast<MfOtaImageProcessor *>(ctx);
        const char *err = nullptr;
        size_t used = 0;
        bool more = false;
        self->mUnpacking = false;
        if (self->mSessionOpen) {
            if (mf_ota_write(self->mInput.data(), self->mInput.size(), &used, &more, &err) != ESP_OK) {
                self->mSessionOpen = false; /* the engine already dropped the session */
                return self->Fail(CHIP_ERROR_WRITE_FAILED, err);
            }
            self->mInput = self->mInput.SubSpan(used);
            uint32_t seq = self->mSeqChecked ? 0 : mf_ota_session_seq();
            if (seq) {
                self->mSeqChecked = true;
                /* Otherwise ConfirmCurrentImage() can never match and providers would re-offer the image */
                if (seq != self->mCsaVersion)
                    return self->Fail(CHIP_ERROR_INVALID_ARGUMENT,
                                      "CSA SoftwareVersion must equal the signed ota_seq of the payload");
            }
        }
        if (more) {
            self->mUnpacking = true;
            if (SystemLayer().StartTimer(System::Clock::Milliseconds32(kUnpackPauseMs), Unpack, self) != CHIP_NO_ERROR)
                self->Fail(CHIP_ERROR_NO_MEMORY, "no timer");
            return;
        }
        if (!self->mFinalizeWaits) return (void)self->mDownloader->FetchNextData();
        /* It was the last block: CHIP does not wait for it */
        bool apply = self->mApplyWaits;
        self->mFinalizeWaits = self->mApplyWaits = false;
        HandleFinalize(reinterpret_cast<intptr_t>(self));
        if (apply && self->mFinalized) HandleApply(reinterpret_cast<intptr_t>(self));
    }

    static void HandleFinalize(intptr_t ctx)
    {
        auto *self = reinterpret_cast<MfOtaImageProcessor *>(ctx);
        const char *err = nullptr;
        uint8_t digest[32];
        if (self->mUnpacking) {
            self->mFinalizeWaits = true;
            return;
        }
        if (!self->mSessionOpen || self->mPayloadDone != self->mPayloadSize) {
            ESP_LOGE(TAG, "Matter OTA finalize: payload incomplete (%" PRIu64 "/%" PRIu64 " B)", self->mPayloadDone,
                     self->mPayloadSize);
            return self->Fail(kOtaDownloadFailed);
        }
        mbedtls_sha256_finish(&self->mSha, digest);
        if (memcmp(digest, self->mDigest, sizeof(digest)) != 0) {
            ESP_LOGE(TAG, "Matter OTA finalize: ImageDigest (SHA-256) mismatch");
            return self->Fail(kOtaDownloadFailed);
        }
        if (mf_ota_finalize(&self->mResult, &err) != ESP_OK) {
            ESP_LOGE(TAG, "Matter OTA finalize: %s", err);
            self->mSessionOpen = false;
            return self->Fail(kOtaDownloadFailed);
        }
        self->mFinalized = true;
        self->ReleaseBlock();
        ESP_LOGI(TAG, "Matter OTA %s ota_seq=%" PRIu32 " downloaded and verified", mf_ota_kind_name(self->mResult.kind),
                 self->mResult.ota_seq);
        post_ota_state(kOtaDownloadComplete);
    }

    static void HandleApply(intptr_t ctx)
    {
        auto *self = reinterpret_cast<MfOtaImageProcessor *>(ctx);
        char msg[128] = "";
        if (self->mFinalizeWaits) {
            self->mApplyWaits = true;
            return;
        }
        post_ota_state(kOtaApplyInProgress);
        if (!self->mFinalized) {
            ESP_LOGE(TAG, "Matter OTA apply: no verified image");
            return self->Fail(kOtaApplyFailed);
        }
        /* Engine commits logic/firmware, saves sw_ver = ota_seq and schedules the reboot */
        esp_err_t err = mf_ota_apply(&self->mResult, msg, sizeof(msg));
        self->mSessionOpen = false;
        if (err != ESP_OK) {
            ESP_LOGE(TAG, "Matter OTA apply failed: %s", msg);
            return self->Fail(kOtaApplyFailed);
        }
        self->Reset();
        post_ota_state(kOtaApplyComplete);
    }

    static void HandleAbort(intptr_t ctx)
    {
        auto *self = reinterpret_cast<MfOtaImageProcessor *>(ctx);
        self->Reset();
        post_ota_state(kOtaDownloadAborted);
    }

    static constexpr uint32_t kUnpackPauseMs = 10;

    OTADownloader *mDownloader = nullptr;
    MutableByteSpan mBlock;
    ByteSpan mInput; /* what is left of mBlock */
    bool mUnpacking = false;
    bool mFinalizeWaits = false, mApplyWaits = false;
    OTAImageHeaderParser mHeaderParser;
    mbedtls_sha256_context mSha;
    uint8_t mDigest[32] = {};
    uint64_t mPayloadSize = 0;
    uint64_t mPayloadDone = 0;
    uint32_t mCsaVersion = 0;
    bool mSessionOpen = false;
    bool mShaActive = false;
    bool mFinalized = false;
    bool mSeqChecked = false;
    mf_ota_result_t mResult = {};
};

MfOtaImageProcessor sImageProcessor;

} // namespace

#endif // CONFIG_ENABLE_OTA_REQUESTOR

esp_err_t mf_matter_ota_init(void)
{
    /* Before node::create()/esp_matter::start(): PlatformMgr().InitChipStack() calls ConfigurationMgr().Init() and
     * BasicInformation / DefaultOTARequestor read the SoftwareVersion through it */
    SetConfigurationMgr(&config_mgr());

#if CONFIG_CUSTOM_DEVICE_INSTANCE_INFO_PROVIDER
    static MfDeviceInstanceInfoProvider sInstanceInfo(config_mgr());
    sInstanceInfo.LoadFromFctry();
    esp_matter::set_custom_device_instance_info_provider(&sInstanceInfo);
#endif

#if CONFIG_ENABLE_OTA_REQUESTOR
    sImageProcessor.SetOTADownloader(&gDownloader);
    static const esp_matter_ota_requestor_impl_t impl = {
        .driver = nullptr,
        .user_consent = nullptr,
        .image_processor = &sImageProcessor,
    };
    esp_matter_ota_config_t cfg = {};
    cfg.impl = &impl;
    /* Registered before esp_matter::start(): esp_matter_ota_requestor_start() runs on kDnssdInitialized */
    esp_err_t err = esp_matter_ota_requestor_set_config(cfg);
    if (err != ESP_OK) return err;
    ESP_LOGI(TAG, "Matter OTA requestor -> mf_ota (SoftwareVersion %" PRIu32 ", ProductID 0x%04x)",
             mf_ota_get_sw_ver(), mf_ota_get_product_id());
#endif
    return ESP_OK;
}
