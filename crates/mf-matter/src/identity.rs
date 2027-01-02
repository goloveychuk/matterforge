//! Making the fabric, and installing it into rs-matter, which only has it in memory.

use core::num::NonZeroU8;

use rs_matter::acl::{AclEntry, AuthMode, Target};
use rs_matter::cert::gen::VALID_FOREVER;
use rs_matter::cert::{CertRef, MAX_CERT_TLV_AND_ASN1_LEN};
use rs_matter::crypto::{
    CanonAeadKey, CanonAeadKeyRef, CanonPkcPublicKey, CanonPkcSecretKey, CanonPkcSecretKeyRef,
    Crypto, PublicKey as _, Rng as _, SecretKey as _, SigningSecretKey as _,
};
use rs_matter::dm::Privilege;
use rs_matter::error::Error;
use rs_matter::onboard::cac::RcacGenerator;
use rs_matter::onboard::noc::NocGenerator;
use rs_matter::tlv::TLVElement;
use rs_matter::Matter;

use crate::provider::{PROVIDER_CLUSTER, PROVIDER_ENDPOINT};
use crate::store::Identity;
use crate::NodeId;

/// Controller and OTA provider in one node, so a device can fetch an update over the session it was announced on.
pub(crate) const OUR_NODE_ID: NodeId = 1;
/// The CSA's test vendor. Other apps show it as the vendor of this fabric.
pub(crate) const VENDOR_ID: u16 = mf_bundle::matter_ota::TEST_VENDOR_ID;
/// Fabrics are told apart by root key and this together, and every root key is new.
const FABRIC_ID: u64 = 1;

pub(crate) fn create<C: Crypto>(crypto: &C) -> Result<Identity, Error> {
    let mut root_buf = [0; MAX_CERT_TLV_AND_ASN1_LEN];
    let mut root = RcacGenerator::new(&mut root_buf);
    let (ca_key, root_cert) = root.generate(crypto, FABRIC_ID, VALID_FOREVER)?;

    let node = issue(crypto, ca_key.access(), root_cert, OUR_NODE_ID)?;

    let mut ipk = CanonAeadKey::new();
    crypto.rand()?.fill_bytes(ipk.access_mut());

    Ok(Identity {
        ca_key: ca_key.access().to_vec(),
        root_cert: root_cert.to_vec(),
        node_key: node.key,
        node_cert: node.cert,
        ipk: ipk.access().to_vec(),
    })
}

/// The keys and the certificate of one node.
pub(crate) struct Issued {
    pub key: Vec<u8>,
    pub public_key: Vec<u8>,
    pub cert: Vec<u8>,
}

pub(crate) fn issue<C: Crypto>(
    crypto: &C,
    ca_key: &[u8],
    root_cert: &[u8],
    id: NodeId,
) -> Result<Issued, Error> {
    let pair = crypto.generate_secret_key()?;
    let mut csr_buf = [0; 512];
    let csr = pair.csr(&mut csr_buf)?;
    let mut key = CanonPkcSecretKey::new();
    pair.write_canon(&mut key)?;
    let mut public_key = CanonPkcPublicKey::new();
    pair.pub_key()?.write_canon(&mut public_key)?;

    let ca_key = CanonPkcSecretKeyRef::try_new(ca_key)?;
    let mut noc_buf = [0; MAX_CERT_TLV_AND_ASN1_LEN];
    let mut issuer = NocGenerator::create(ca_key, root_cert, &[], &mut noc_buf)?;
    let cert = issuer.generate(crypto, csr, id, &[], VALID_FOREVER)?;
    Ok(Issued {
        key: key.access().to_vec(),
        public_key: public_key.access().to_vec(),
        cert: cert.to_vec(),
    })
}

pub(crate) fn public_key(cert: &[u8]) -> Result<Vec<u8>, Error> {
    Ok(CertRef::new(TLVElement::new(cert)).pubkey()?.to_vec())
}

pub(crate) fn install<C: Crypto>(
    matter: &Matter<'_>,
    crypto: &C,
    identity: &Identity,
) -> Result<NonZeroU8, Error> {
    // The devices may use the OTA provider and nothing else of ours
    let mut devices = AclEntry::new(None, Privilege::OPERATE, AuthMode::Case);
    devices.add_target(Target::new(
        Some(PROVIDER_ENDPOINT),
        Some(PROVIDER_CLUSTER),
        None,
    ))?;

    let key = CanonPkcSecretKeyRef::try_new(&identity.node_key)?;
    let ipk = CanonAeadKeyRef::try_new(&identity.ipk)?;
    let index = matter.with_state(|state| {
        let fabric = state.fabrics.add(
            crypto,
            key,
            &identity.root_cert,
            &identity.node_cert,
            &[],
            Some(ipk),
            VENDOR_ID,
            OUR_NODE_ID,
        )?;
        fabric.acl_add(devices)?;
        Ok::<_, Error>(fabric.fab_idx())
    })?;
    matter.transport().notify_mdns_changed();
    Ok(index)
}
