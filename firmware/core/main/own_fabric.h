/*
 * Membership of MatterForge's own fabric (`matterforge serve`), written to fctry `mf/fabric` when a board is flashed. The
 * device adds the fabric itself once another app has paired it, which has put it on the network: what AddTrustedRootCert,
 * AddNOC and CommissioningComplete do for a commissioner, without one. Only depends on CHIP; own_fabric.cpp has the NVS and
 * the events.
 */
#pragma once

#include <access/AccessControl.h>
#include <credentials/CHIPCert.h>
#include <credentials/FabricTable.h>
#include <credentials/GroupDataProvider.h>
#include <crypto/OperationalKeystore.h>
#include <lib/core/CHIPEncoding.h>

namespace own_fabric {

constexpr uint16_t kVendorId = 0xFFF1; /* identity.rs VENDOR_ID */
constexpr char kLabel[] = "MatterForge";

/* crates/mf-matter/src/provision.rs: version 1 | public key 65, private key 32 | IPK 16 | node id of the controller u64 |
 * length of the root certificate u16 | root certificate | our certificate. Points into the blob. */
struct Identity {
    chip::ByteSpan keys, ipk, root, noc;
    chip::NodeId controller = chip::kUndefinedNodeId, node = chip::kUndefinedNodeId;
    chip::FabricId fabric = chip::kUndefinedFabricId;
    chip::Crypto::P256PublicKey root_key;

    CHIP_ERROR Parse(const chip::ByteSpan &blob)
    {
        constexpr size_t kKeys = 97, kIpk = chip::Crypto::CHIP_CRYPTO_SYMMETRIC_KEY_LENGTH_BYTES;
        constexpr size_t kHead = 1 + kKeys + kIpk + 8 + 2;
        VerifyOrReturnError(blob.size() > kHead && blob[0] == 1, CHIP_ERROR_INVALID_ARGUMENT);
        keys = blob.SubSpan(1, kKeys);
        ipk = blob.SubSpan(1 + kKeys, kIpk);
        const uint8_t *p = blob.data() + 1 + kKeys + kIpk;
        controller = chip::Encoding::LittleEndian::Get64(p);
        size_t root_len = chip::Encoding::LittleEndian::Get16(p + 8);
        VerifyOrReturnError(root_len < blob.size() - kHead, CHIP_ERROR_INVALID_ARGUMENT);
        root = blob.SubSpan(kHead, root_len);
        noc = blob.SubSpan(kHead + root_len);
        ReturnErrorOnFailure(chip::Credentials::ExtractNodeIdFabricIdFromOpCert(noc, &node, &fabric));
        chip::Credentials::P256PublicKeySpan key;
        ReturnErrorOnFailure(chip::Credentials::ExtractPublicKeyFromChipCert(root, key));
        root_key = key;
        /* CHIP does not compare them, and no connection would ever work */
        ReturnErrorOnFailure(chip::Credentials::ExtractPublicKeyFromChipCert(noc, key));
        VerifyOrReturnError(key.data_equal(keys.SubSpan(0, key.size())), CHIP_ERROR_INVALID_ARGUMENT);
        return CHIP_NO_ERROR;
    }
};

struct Stack {
    chip::FabricTable &fabrics;
    chip::Crypto::OperationalKeystore &keys;
    chip::Credentials::GroupDataProvider &groups;
    chip::Access::AccessControl &acl;
};

/* Hands the key pair to the keystore of CHIP, which only takes one from another keystore. */
class GivenKey final : public chip::Crypto::OperationalKeystore {
public:
    explicit GivenKey(const chip::ByteSpan &keys) : mKeys(keys) {}

    CHIP_ERROR ExportOpKeypairForFabric(chip::FabricIndex, chip::Crypto::P256SerializedKeypair &out) override
    {
        ReturnErrorOnFailure(out.SetLength(mKeys.size()));
        memcpy(out.Bytes(), mKeys.data(), mKeys.size());
        return CHIP_NO_ERROR;
    }
    bool HasOpKeypairForFabric(chip::FabricIndex) const override { return true; }
    CHIP_ERROR RemoveOpKeypairForFabric(chip::FabricIndex) override { return CHIP_NO_ERROR; }

    bool HasPendingOpKeypair() const override { return false; }
    CHIP_ERROR NewOpKeypairForFabric(chip::FabricIndex, chip::MutableByteSpan &) override { return kNo; }
    CHIP_ERROR ActivateOpKeypairForFabric(chip::FabricIndex, const chip::Crypto::P256PublicKey &) override { return kNo; }
    CHIP_ERROR CommitOpKeypairForFabric(chip::FabricIndex) override { return kNo; }
    void RevertPendingKeypair() override {}
    CHIP_ERROR SignWithOpKeypair(chip::FabricIndex, const chip::ByteSpan &,
                                 chip::Crypto::P256ECDSASignature &) const override
    {
        return kNo;
    }
    chip::Crypto::P256Keypair *AllocateEphemeralKeypairForCASE() override { return nullptr; }
    void ReleaseEphemeralKeypair(chip::Crypto::P256Keypair *) override {}

private:
    static constexpr CHIP_ERROR kNo = CHIP_ERROR_NOT_IMPLEMENTED;
    chip::ByteSpan mKeys;
};

inline CHIP_ERROR AddPending(const Stack &s, const Identity &id, chip::FabricIndex index)
{
    GivenKey key(id.keys);
    ReturnErrorOnFailure(s.keys.MigrateOpKeypairForFabric(index, key));
    ReturnErrorOnFailure(s.fabrics.AddNewPendingTrustedRootCert(id.root));
    chip::FabricIndex added = chip::kUndefinedFabricIndex;
    ReturnErrorOnFailure(s.fabrics.AddNewPendingFabricWithOperationalKeystore(id.noc, chip::ByteSpan(), kVendorId, &added));
    VerifyOrReturnError(added == index, CHIP_ERROR_INTERNAL);

    const chip::FabricInfo *fabric = s.fabrics.FindFabricWithIndex(index);
    VerifyOrReturnError(fabric, CHIP_ERROR_INTERNAL);
    uint8_t compressed[sizeof(uint64_t)];
    chip::MutableByteSpan compressed_id(compressed);
    ReturnErrorOnFailure(fabric->GetCompressedFabricIdBytes(compressed_id));
    chip::Credentials::GroupDataProvider::KeySet ipk(
        chip::Credentials::GroupDataProvider::kIdentityProtectionKeySetId,
        chip::Credentials::GroupDataProvider::SecurityPolicy::kTrustFirst, 1);
    memcpy(ipk.epoch_keys[0].key, id.ipk.data(), id.ipk.size());
    ReturnErrorOnFailure(s.groups.SetKeySet(index, compressed_id, ipk));

    chip::Access::AccessControl::Entry admin;
    ReturnErrorOnFailure(s.acl.PrepareEntry(admin));
    ReturnErrorOnFailure(admin.SetFabricIndex(index));
    ReturnErrorOnFailure(admin.SetPrivilege(chip::Access::Privilege::kAdminister));
    ReturnErrorOnFailure(admin.SetAuthMode(chip::Access::AuthMode::kCase));
    ReturnErrorOnFailure(admin.AddSubject(nullptr, id.controller));
    return s.acl.CreateEntry(nullptr, index, nullptr, admin);
}

inline CHIP_ERROR Add(const Stack &s, const Identity &id)
{
    chip::FabricIndex index = chip::kUndefinedFabricIndex;
    ReturnErrorOnFailure(s.fabrics.PeekFabricIndexForNextAddition(index));
    auto clear = [&] {
        (void)s.keys.RemoveOpKeypairForFabric(index);
        (void)s.groups.RemoveFabric(index);
        (void)s.acl.DeleteAllEntriesForFabric(index);
    };
    clear(); /* left by a power cut in here */
    CHIP_ERROR err = AddPending(s, id, index);
    if (err == CHIP_NO_ERROR) err = s.fabrics.CommitPendingFabricData();
    if (err != CHIP_NO_ERROR) {
        s.fabrics.RevertPendingFabricData();
        clear();
        return err;
    }
    (void)s.fabrics.SetFabricLabel(index, chip::CharSpan::fromCharString(kLabel));
    return CHIP_NO_ERROR;
}

enum class Result { kNothing, kAdded, kLeft };

/* Call at boot and after every change of the fabrics. `joined`: the node id this identity was added with, 0 = not yet; to
 * be kept. kLeft: somebody has removed the fabric, so the identity has to be erased, or a factory reset would bring it
 * back. */
inline CHIP_ERROR Settle(const Stack &s, const Identity &id, chip::NodeId &joined, Result &result)
{
    result = Result::kNothing;
    const chip::FabricInfo *ours = s.fabrics.FindFabric(id.root_key, id.fabric);
    if (ours && ours->GetNodeId() == id.node) {
        joined = id.node;
        return CHIP_NO_ERROR;
    }
    if (!ours && joined == id.node) {
        joined = 0;
        result = Result::kLeft;
        return CHIP_NO_ERROR;
    }
    if (s.fabrics.FabricCount() == 0) return CHIP_NO_ERROR; /* not on a network yet */
    /* Paired with a code before it was flashed: the server now knows it by the new id */
    if (ours) ReturnErrorOnFailure(s.fabrics.Delete(ours->GetFabricIndex()));
    ReturnErrorOnFailure(Add(s, id));
    joined = id.node;
    result = Result::kAdded;
    return CHIP_NO_ERROR;
}

} // namespace own_fabric
