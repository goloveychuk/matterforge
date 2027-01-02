use std::path::Path;

use ed25519_dalek::{Signature, Signer};
pub use ed25519_dalek::{SigningKey, VerifyingKey};

use crate::{BundleError, LogicHeader, Result, MF_LOGIC_SIGNED_OFF};

/// Generate a fresh Ed25519 keypair from the OS CSPRNG.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub fn generate_keypair() -> SigningKey {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).expect("OS random number generator unavailable");
    SigningKey::from_bytes(&seed)
}

/// Keypair from caller-supplied entropy (e.g. browser `crypto.getRandomValues`).
pub fn keypair_from_seed(seed: &[u8]) -> Result<SigningKey> {
    let seed: [u8; 32] = seed
        .try_into()
        .map_err(|_| BundleError::BadKey(format!("expected a 32-byte seed, got {}", seed.len())))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Parse a 64-char hex Ed25519 secret seed (the `.matterforge/signing.key` format).
pub fn parse_signing_key(hex_str: &str) -> Result<SigningKey> {
    let bytes = hex::decode(hex_str.trim()).map_err(|e| BundleError::BadKey(e.to_string()))?;
    keypair_from_seed(&bytes)
}

/// Lower-case hex of the 32-byte secret seed (the `.matterforge/signing.key` format).
pub fn signing_key_to_hex(key: &SigningKey) -> String {
    hex::encode(key.to_bytes())
}

/// Lower-case hex of the 32-byte public key (what gets provisioned into `fctry`).
pub fn verifying_key_hex(key: &VerifyingKey) -> String {
    hex::encode(key.to_bytes())
}

/// [`parse_signing_key`] of a file.
pub fn load_signing_key(path: &Path) -> Result<SigningKey> {
    parse_signing_key(&std::fs::read_to_string(path)?)
}

fn signed_region(bundle: &[u8]) -> Result<&[u8]> {
    let header = LogicHeader::from_bytes(bundle)?;
    if header.total_len as usize != bundle.len() {
        return Err(BundleError::LengthMismatch {
            header: header.total_len,
            actual: bundle.len(),
        });
    }
    Ok(&bundle[MF_LOGIC_SIGNED_OFF..])
}

/// Sign `[72 .. total_len)` in place, writing the signature into bytes `[8 .. 72)`.
pub(crate) fn sign_bundle(bundle: &mut [u8], key: &SigningKey) -> Result<()> {
    let sig = key.sign(signed_region(bundle)?);
    bundle[8..72].copy_from_slice(&sig.to_bytes());
    Ok(())
}

/// Verify the Ed25519 signature over `[72 .. total_len)`.
pub fn verify_bundle(bundle: &[u8], key: &VerifyingKey) -> Result<()> {
    let region = signed_region(bundle)?;
    let sig = Signature::from_bytes(bundle[8..72].try_into().unwrap());
    key.verify_strict(region, &sig)
        .map_err(|_| BundleError::BadSignature)
}
