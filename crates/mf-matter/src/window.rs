//! Pairing codes: reading those of other apps, and making the one another app joins our device with.
//!
//! For a window we open, the device never learns the passcode, only a verifier made from it, and it forgets that when the
//! window closes.

use std::time::{Duration, SystemTime};

use anyhow::{bail, Result};
use rs_matter::crypto::{
    Crypto, CryptoSensitive, CryptoSensitiveRef, EcPoint as _, EcScalar as _, PbKdf as _, Rng as _,
};
use rs_matter::error::{Error, ErrorCode};
use rs_matter::pairing::qr::{no_optional_data, CommFlowType, QrPayload, QrTextRenderer};
use rs_matter::pairing::qr::{NoOptionalData, Qr};
use rs_matter::pairing::{BasicCommData, DiscoveryCapabilities};
use rs_matter::transport::network::mdns::CommissionableFilter;

/// What Matter allows.
pub(crate) const MINUTES: core::ops::RangeInclusive<u8> = 3..=15;

/// A pairing window of a device, for another app to join it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingWindow {
    /// The text of the QR code, `MT:…`
    pub qr: String,
    /// The same as 11 digits, `1234-567-8901`
    pub manual_code: String,
    pub expires_at: SystemTime,
}

/// The code a device is flashed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupCode {
    pub qr: String,
    pub manual_code: String,
}

/// The code of a new device, which has no network yet and is found over Bluetooth.
pub fn setup_code(
    vendor_id: u16,
    product_id: u16,
    passcode: u32,
    discriminator: u16,
) -> Result<SetupCode> {
    let ids = (vendor_id, product_id);
    encode(DiscoveryCapabilities::BLE, ids, passcode, discriminator)
}

fn encode(
    found_by: DiscoveryCapabilities,
    (vendor_id, product_id): (u16, u16),
    passcode: u32,
    discriminator: u16,
) -> Result<SetupCode> {
    let data = || BasicCommData {
        password: passcode.to_le_bytes().into(),
        discriminator,
    };
    let payload: QrPayload<'_, NoOptionalData> = QrPayload::new(
        found_by,
        CommFlowType::Standard,
        data(),
        vendor_id,
        product_id,
        "",
        no_optional_data,
    );
    // 22 characters
    let mut buf = [0; 64];
    let (qr, _) = payload.as_str(&mut buf)?;
    Ok(SetupCode {
        qr: qr.to_string(),
        manual_code: data().compute_pretty_pairing_code().to_string(),
    })
}

/// What a device needs to let someone in.
pub(crate) struct Secrets {
    passcode: u32,
    pub discriminator: u16,
    pub iterations: u32,
    pub salt: [u8; 32],
    pub verifier: [u8; VERIFIER_LEN],
}

const SCALAR_LEN: usize = 32;
const POINT_LEN: usize = 65;
const VERIFIER_LEN: usize = SCALAR_LEN + POINT_LEN;
const ITERATIONS: u32 = 2000;

impl Secrets {
    pub fn new<C: Crypto>(crypto: &C) -> Result<Self, Error> {
        let mut rand = crypto.rand()?;
        let passcode = loop {
            let passcode = rand.next_u32() % 100_000_000;
            if mf_bundle::is_valid_matter_passcode(passcode) {
                break passcode;
            }
        };
        let discriminator = (rand.next_u32() % 4096) as u16;
        let mut salt = [0; 32];
        rand.fill_bytes(&mut salt);
        Ok(Self {
            passcode,
            discriminator,
            iterations: ITERATIONS,
            verifier: verifier(crypto, passcode, ITERATIONS, &salt)?,
            salt,
        })
    }

    pub fn window(&self, vendor_id: u16, product_id: u16, open: Duration) -> Result<PairingWindow> {
        // It is on the network already
        let found_by = DiscoveryCapabilities::IP;
        let ids = (vendor_id, product_id);
        let code = encode(found_by, ids, self.passcode, self.discriminator)?;
        Ok(PairingWindow {
            qr: code.qr,
            manual_code: code.manual_code,
            expires_at: SystemTime::now() + open,
        })
    }
}

/// The registration record of SPAKE2+, `w0 || L`, which rs-matter does not offer:
///
/// ```text
/// w0s || w1s = PBKDF2(passcode, salt), 40 bytes each
/// w0 = w0s mod n, w1 = w1s mod n, L = w1 * G
/// ```
fn verifier<C: Crypto>(
    crypto: &C,
    passcode: u32,
    iterations: u32,
    salt: &[u8],
) -> Result<[u8; VERIFIER_LEN], Error> {
    let passcode = passcode.to_le_bytes();
    let mut ws = CryptoSensitive::<80>::new();
    crypto.pbkdf()?.derive(
        CryptoSensitiveRef::<4>::new(&passcode),
        iterations as usize,
        salt,
        &mut ws,
    )?;
    let (w0s, w1s) = ws.reference().split::<40, 40>();
    let mut w0 = CryptoSensitive::<SCALAR_LEN>::new();
    crypto.ec_scalar_mod_p(w0s)?.write_canon(&mut w0)?;
    let mut l = CryptoSensitive::<POINT_LEN>::new();
    crypto
        .ec_generator_point()?
        .mul(&crypto.ec_scalar_mod_p(w1s)?)?
        .write_canon(&mut l)?;

    let mut out = [0; VERIFIER_LEN];
    out[..SCALAR_LEN].copy_from_slice(w0.access());
    out[SCALAR_LEN..].copy_from_slice(l.access());
    Ok(out)
}

/// A code from another app: the passcode, and what the device announces. 11 digits only tell 16 kinds of devices apart, so
/// more than one can match.
pub(crate) fn parse(code: &str) -> Result<(u32, CommissionableFilter)> {
    let code = code.trim();
    let (passcode, mut filter) = if code.starts_with("MT:") {
        let mut buf = [0; 512];
        let Ok(qr) = QrPayload::parse(code, &mut buf) else {
            bail!("{code} is not a valid Matter QR code");
        };
        (qr.passcode(), CommissionableFilter::for_qr_code(&qr))
    } else {
        let Ok(manual) = QrPayload::parse_pairing_code(code) else {
            bail!(
                "{code} is not a valid pairing code: it has 11 digits, or starts with MT: if it is the text of a QR code"
            );
        };
        (
            manual.passcode(),
            CommissionableFilter::for_pairing_code(&manual),
        )
    };
    filter.commissioning_mode_only = true;
    Ok((passcode, filter))
}

/// `text` as a QR code of block characters, for a terminal.
pub fn render_qr(text: &str) -> Result<String> {
    let render = || -> Result<String, Error> {
        let (mut tmp, mut code, mut out) = (vec![0; 4096], vec![0; 4096], vec![0; 16384]);
        let qr = Qr::compute(text, &mut tmp, &mut code).map_err(|_| ErrorCode::BufferTooSmall)?;
        let (text, _) = QrTextRenderer::Unicode(qr).render(2, false, &mut out)?;
        Ok(text.to_string())
    };
    Ok(render()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rs_matter::crypto::test_only_crypto;

    /// The verifier of the CHIP SDK's example devices, from its `spake2p gen-verifier`.
    #[test]
    fn makes_the_verifier_of_the_reference_implementation() {
        let expected = "b96170aae803346884724fe9a3b287c30330c2a660375d17bb205a8cf1aecb350457f8ab79ee253ab6a8e46bb09e543ae4\
                        22736de501e3db37d441fe344920d09548e4c18240630c4ff4913c53513839b7c07fcc0627a1b8573a149fcd1fa466cf";
        let made = verifier(&test_only_crypto(), 20202021, 1000, b"SPAKE2P Key Salt").unwrap();
        assert_eq!(hex::encode(made), expected);
    }

    #[test]
    fn a_window_can_be_joined_with_either_code() {
        let secrets = Secrets::new(&test_only_crypto()).unwrap();
        let window = secrets
            .window(0xFFF1, 0x8000, Duration::from_secs(180))
            .unwrap();

        let (passcode, filter) = parse(&window.qr).unwrap();
        assert_eq!(passcode, secrets.passcode);
        assert_eq!(filter.discriminator, Some(secrets.discriminator));

        let (passcode, filter) = parse(&window.manual_code).unwrap();
        assert_eq!(passcode, secrets.passcode);
        assert_eq!(
            filter.short_discriminator,
            Some((secrets.discriminator >> 8) as u8)
        );
        assert!(render_qr(&window.qr).unwrap().lines().count() > 10);
    }

    #[test]
    fn a_mistyped_code_is_refused() {
        assert_eq!(parse(" 3497-011-2332 ").unwrap().0, 20202021);
        for code in [
            "34970112333",
            "3497011233",
            "",
            "MT:",
            "MT:-24J0AFN00KA0648G0",
        ] {
            assert!(parse(code).is_err(), "{code}");
        }
    }
}
