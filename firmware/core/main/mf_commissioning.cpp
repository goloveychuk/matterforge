/*
 * Per-device Matter commissioning credentials (passcode + discriminator) read from `fctry` NVS
 * (`mf/passcode` u32, `mf/discrim` u16; falls back to the standard CSA test values 20202021 / 3840)
 * plus boot-time stdout printing of the 11-digit manual code and Base38 `MT:...` QR payload.
 */
#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include <crypto/CHIPCryptoPAL.h>
#include <esp_log.h>
#include <esp_matter.h>
#include <esp_matter_providers.h>
#include <mbedtls/sha256.h>
#include <nvs.h>
#include <nvs_flash.h>
#include <platform/CommissionableDataProvider.h>
#include <setup_payload/OnboardingCodesUtil.h>

#include "mf_core.h"

static const char *TAG = "mf_comm";

static constexpr uint32_t kDefaultPasscode      = 20202021u;
static constexpr uint16_t kDefaultDiscriminator = 3840u; /* 0xF00 */
static constexpr uint32_t kSpake2pIterations    = 1000u;

class MfCommissionableDataProvider final : public chip::DeviceLayer::CommissionableDataProvider {
public:
    void LoadFromFctry()
    {
        mPasscode = kDefaultPasscode;
        mDiscriminator = kDefaultDiscriminator;
        mFromFctry = false;

        (void)nvs_flash_init_partition("fctry");
        nvs_handle_t h = 0;
        if (nvs_open_from_partition("fctry", "mf", NVS_READONLY, &h) == ESP_OK) {
            uint32_t pc = 0;
            uint16_t disc = 0;
            if (nvs_get_u32(h, "passcode", &pc) == ESP_OK && chip::PayloadContents::IsValidSetupPIN(pc)) {
                mPasscode = pc;
                mFromFctry = true;
            }
            if (nvs_get_u16(h, "discrim", &disc) == ESP_OK && disc <= chip::kMaxDiscriminatorValue) {
                mDiscriminator = disc;
                mFromFctry = true;
            }
            nvs_close(h);
        }

        /* Derive deterministic 16-byte salt from passcode + discriminator */
        uint8_t digest[32];
        mbedtls_sha256_context sha;
        mbedtls_sha256_init(&sha);
        mbedtls_sha256_starts(&sha, 0);
        static const char kDomain[] = "matterforge-spake2p-salt-v1";
        mbedtls_sha256_update(&sha, (const uint8_t *)kDomain, sizeof(kDomain) - 1);
        uint8_t le[6] = {
            (uint8_t)(mPasscode & 0xFF),        (uint8_t)((mPasscode >> 8) & 0xFF),
            (uint8_t)((mPasscode >> 16) & 0xFF),(uint8_t)((mPasscode >> 24) & 0xFF),
            (uint8_t)(mDiscriminator & 0xFF),   (uint8_t)((mDiscriminator >> 8) & 0xFF),
        };
        mbedtls_sha256_update(&sha, le, sizeof(le));
        mbedtls_sha256_finish(&sha, digest);
        mbedtls_sha256_free(&sha);
        memcpy(mSalt, digest, sizeof(mSalt));

        chip::Crypto::Spake2pVerifier verifier;
        CHIP_ERROR err = verifier.Generate(kSpake2pIterations, chip::ByteSpan(mSalt, sizeof(mSalt)), mPasscode);
        if (err == CHIP_NO_ERROR) {
            chip::MutableByteSpan out(mVerifier, sizeof(mVerifier));
            err = verifier.Serialize(out);
            if (err == CHIP_NO_ERROR) {
                mVerifierLen = out.size();
                mVerifierReady = true;
            }
        }
        if (!mVerifierReady) {
            ESP_LOGE(TAG, "Spake2pVerifier::Generate failed");
        }
    }

    CHIP_ERROR GetSetupDiscriminator(uint16_t &setupDiscriminator) override
    {
        setupDiscriminator = mDiscriminator;
        return CHIP_NO_ERROR;
    }

    CHIP_ERROR SetSetupDiscriminator(uint16_t setupDiscriminator) override
    {
        if (setupDiscriminator > chip::kMaxDiscriminatorValue) return CHIP_ERROR_INVALID_ARGUMENT;
        mDiscriminator = setupDiscriminator;
        return CHIP_NO_ERROR;
    }

    CHIP_ERROR GetSpake2pIterationCount(uint32_t &iterationCount) override
    {
        iterationCount = kSpake2pIterations;
        return CHIP_NO_ERROR;
    }

    CHIP_ERROR GetSpake2pSalt(chip::MutableByteSpan &saltBuf) override
    {
        if (saltBuf.size() < sizeof(mSalt)) return CHIP_ERROR_BUFFER_TOO_SMALL;
        memcpy(saltBuf.data(), mSalt, sizeof(mSalt));
        saltBuf.reduce_size(sizeof(mSalt));
        return CHIP_NO_ERROR;
    }

    CHIP_ERROR GetSpake2pVerifier(chip::MutableByteSpan &verifierBuf, size_t &outVerifierLen) override
    {
        if (!mVerifierReady) return CHIP_ERROR_INCORRECT_STATE;
        outVerifierLen = mVerifierLen;
        if (verifierBuf.size() < mVerifierLen) return CHIP_ERROR_BUFFER_TOO_SMALL;
        memcpy(verifierBuf.data(), mVerifier, mVerifierLen);
        verifierBuf.reduce_size(mVerifierLen);
        return CHIP_NO_ERROR;
    }

    CHIP_ERROR GetSetupPasscode(uint32_t &setupPasscode) override
    {
        setupPasscode = mPasscode;
        return CHIP_NO_ERROR;
    }

    CHIP_ERROR SetSetupPasscode(uint32_t setupPasscode) override
    {
        if (!chip::PayloadContents::IsValidSetupPIN(setupPasscode)) return CHIP_ERROR_INVALID_ARGUMENT;
        mPasscode = setupPasscode;
        return CHIP_NO_ERROR;
    }

    uint32_t Passcode() const { return mPasscode; }
    uint16_t Discriminator() const { return mDiscriminator; }
    bool FromFctry() const { return mFromFctry; }

private:
    uint32_t mPasscode = kDefaultPasscode;
    uint16_t mDiscriminator = kDefaultDiscriminator;
    bool mFromFctry = false;
    bool mVerifierReady = false;
    uint8_t mSalt[16] = {};
    uint8_t mVerifier[chip::Crypto::kSpake2p_VerifierSerialized_Length] = {};
    size_t mVerifierLen = 0;
};

static MfCommissionableDataProvider s_comm_provider;

esp_err_t mf_commissioning_init(void)
{
    s_comm_provider.LoadFromFctry();
#ifdef CONFIG_CUSTOM_COMMISSIONABLE_DATA_PROVIDER
    esp_matter::set_custom_commissionable_data_provider(&s_comm_provider);
#else
    chip::DeviceLayer::SetCommissionableDataProvider(&s_comm_provider);
#endif
    return ESP_OK;
}

void mf_commissioning_print_codes(void)
{
    const uint16_t vid = CONFIG_DEVICE_VENDOR_ID;
    const uint16_t pid = CONFIG_DEVICE_PRODUCT_ID;
    const uint16_t disc = s_comm_provider.Discriminator();
    const uint32_t pin = s_comm_provider.Passcode();

    chip::PayloadContents payload;
    payload.vendorID = vid;
    payload.productID = pid;
    payload.rendezvousInformation.SetValue(chip::RendezvousInformationFlag::kBLE);
    payload.discriminator.SetLongValue(disc);
    payload.setUpPINCode = pin;
    char manual[12] = "", qr[24] = ""; /* 11 digits, and "MT:" + 19 characters */
    chip::MutableCharSpan manual_span(manual), qr_span(qr);
    (void)GetManualPairingCode(manual_span, payload); /* logs its errors */
    (void)GetQRCode(qr_span, payload);

    printf("\n=== MatterForge Matter Pairing (%s) ===\n",
           s_comm_provider.FromFctry() ? "fctry provisioned" : "default test credentials");
    printf("Manual code : %.4s-%.3s-%.4s (%s)\n", manual, manual + 4, manual + 7, manual);
    printf("QR payload  : %s\n", qr);
    printf("Passcode    : %" PRIu32 " | Discriminator: %u (0x%03X) | VID: 0x%04X PID: 0x%04X\n",
           pin, (unsigned)disc, (unsigned)disc, (unsigned)vid, (unsigned)pid);
    printf("===========================================\n");
    fflush(stdout);
}
