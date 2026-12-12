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

#include "mf_core.h"

static const char *TAG = "mf_comm";

static constexpr uint32_t kDefaultPasscode      = 20202021u;
static constexpr uint16_t kDefaultDiscriminator = 3840u; /* 0xF00 */
static constexpr uint32_t kSpake2pIterations    = 1000u;

static bool is_valid_passcode(uint32_t p)
{
    if (p == 0 || p > 99999998u) return false;
    switch (p) {
    case 11111111u:
    case 22222222u:
    case 33333333u:
    case 44444444u:
    case 55555555u:
    case 66666666u:
    case 77777777u:
    case 88888888u:
    case 99999999u:
    case 12345678u:
    case 87654321u:
        return false;
    default:
        return true;
    }
}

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
            if (nvs_get_u32(h, "passcode", &pc) == ESP_OK && is_valid_passcode(pc)) {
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
        if (!is_valid_passcode(setupPasscode)) return CHIP_ERROR_INVALID_ARGUMENT;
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

/* Verhoeff check digit + 11-digit Matter manual pairing code */
static char verhoeff_digit(const char *digits, size_t n)
{
    static const uint8_t d[10][10] = {
        {0,1,2,3,4,5,6,7,8,9}, {1,2,3,4,0,6,7,8,9,5}, {2,3,4,0,1,7,8,9,5,6},
        {3,4,0,1,2,8,9,5,6,7}, {4,0,1,2,3,9,5,6,7,8}, {5,9,8,7,6,0,4,3,2,1},
        {6,5,9,8,7,1,0,4,3,2}, {7,6,5,9,8,2,1,0,4,3}, {8,7,6,5,9,3,2,1,0,4},
        {9,8,7,6,5,4,3,2,1,0},
    };
    static const uint8_t p[8][10] = {
        {0,1,2,3,4,5,6,7,8,9}, {1,5,7,6,2,8,3,0,9,4}, {5,8,0,3,7,9,6,1,4,2},
        {8,9,1,6,0,4,3,5,2,7}, {9,4,5,3,1,2,6,8,7,0}, {4,2,8,6,5,7,3,9,0,1},
        {2,7,9,3,8,0,6,4,1,5}, {7,0,4,6,9,1,3,2,5,8},
    };
    static const uint8_t inv[10] = {0,4,3,2,1,5,6,7,8,9};
    uint8_t c = 0;
    for (size_t i = 0; i < n; i++) {
        uint8_t dig = (uint8_t)(digits[n - 1 - i] - '0');
        c = d[c][p[(i + 1) & 7][dig]];
    }
    return (char)('0' + inv[c]);
}

static void encode_manual_code(uint16_t disc, uint32_t pin, char out[12])
{
    uint32_t short_disc = (disc >> 8) & 0xFu;
    uint32_t c1 = (short_disc >> 2) & 0x3u;
    uint32_t c2 = ((short_disc & 0x3u) << 14) | (pin & 0x3FFFu);
    uint32_t c3 = (pin >> 14) & 0x1FFFu;
    snprintf(out, 11, "%1" PRIu32 "%05" PRIu32 "%04" PRIu32, c1, c2, c3);
    out[10] = verhoeff_digit(out, 10);
    out[11] = '\0';
}

/* Matter Base38 QR payload (11 bytes -> "MT:" + 19 chars) */
static void encode_qr_code(uint16_t vid, uint16_t pid, uint16_t disc, uint32_t pin, uint8_t caps, char out[24])
{
    static const char kB38[] = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-.";
    uint8_t raw[11] = {};
    auto put_bits = [&](int bit_pos, uint32_t val, int width) {
        for (int i = 0; i < width; i++) {
            if ((val >> i) & 1u) {
                int p = bit_pos + i;
                raw[p >> 3] |= (uint8_t)(1u << (p & 7));
            }
        }
    };
    put_bits(0,  0,    3);  /* version */
    put_bits(3,  vid,  16); /* vendor id */
    put_bits(19, pid,  16); /* product id */
    put_bits(35, 0,    2);  /* standard flow */
    put_bits(37, caps, 8);  /* discovery capabilities (0x02 = BLE) */
    put_bits(45, disc, 12); /* discriminator */
    put_bits(57, pin,  27); /* setup passcode */

    size_t pos = 0;
    out[pos++] = 'M';
    out[pos++] = 'T';
    out[pos++] = ':';
    for (int i = 0; i < 11; i += 3) {
        int rem = 11 - i;
        int nbytes = rem >= 3 ? 3 : rem;
        uint32_t v = 0;
        for (int b = 0; b < nbytes; b++) v |= ((uint32_t)raw[i + b]) << (8 * b);
        int chars = (nbytes == 3) ? 5 : (nbytes == 2 ? 4 : 2);
        for (int c = 0; c < chars; c++) {
            out[pos++] = kB38[v % 38u];
            v /= 38u;
        }
    }
    out[pos] = '\0';
}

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

    char manual[12];
    char qr[24];
    encode_manual_code(disc, pin, manual);
    encode_qr_code(vid, pid, disc, pin, 0x02 /* BLE */, qr);

    printf("\n=== MatterForge Matter Pairing (%s) ===\n",
           s_comm_provider.FromFctry() ? "fctry provisioned" : "default test credentials");
    printf("Manual code : %.4s-%.3s-%.4s (%s)\n", manual, manual + 4, manual + 7, manual);
    printf("QR payload  : %s\n", qr);
    printf("Passcode    : %" PRIu32 " | Discriminator: %u (0x%03X) | VID: 0x%04X PID: 0x%04X\n",
           pin, (unsigned)disc, (unsigned)disc, (unsigned)vid, (unsigned)pid);
    printf("===========================================\n");
    fflush(stdout);
}
