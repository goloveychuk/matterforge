//! Talking to devices: adding them to the fabric, and everything we ask of them afterwards.

use core::future::Future;
use core::num::NonZeroU8;
use std::collections::HashMap;
use std::time::Duration as StdDuration;

use anyhow::{anyhow, bail, Context as _, Result};
use rs_matter::cert::gen::VALID_FOREVER;
use rs_matter::cert::{MAX_CERT_TLV_AND_ASN1_LEN, MAX_CERT_TLV_LEN};
use rs_matter::crypto::{CanonPkcSecretKeyRef, Crypto};
use rs_matter::dm::clusters::decl::administrator_commissioning::{
    AdministratorCommissioningClient as _, AdministratorCommissioningCmdRequests as _,
    CommissioningWindowStatusEnum,
};
use rs_matter::dm::clusters::decl::basic_information::BasicInformationClient as _;
use rs_matter::dm::clusters::decl::operational_credentials::{
    FabricDescriptorStruct, NodeOperationalCertStatusEnum, OperationalCredentialsAttrReads as _,
    OperationalCredentialsClient as _,
};
use rs_matter::dm::clusters::decl::ota_software_update_requestor::{
    AnnouncementReasonEnum, OtaSoftwareUpdateRequestorClient as _, UpdateStateEnum,
};
use rs_matter::error::{Error, ErrorCode};
use rs_matter::im::{invoke_cmd, read_attr_with};
use rs_matter::onboard::noc::NocGenerator;
use rs_matter::onboard::{CommissionOptions, Commissioner};
use rs_matter::sc::ExchangeInitiator as _;
use rs_matter::tlv::{FromTLV as _, OctetStr, TLVArray};
use rs_matter::transport::exchange::Exchange;
use rs_matter::transport::network::mdns::{CommissionableFilter, MdnsBrowseMatch, MdnsBrowseQuery};
use rs_matter::transport::network::Address;
use rs_matter::utils::timers::{with_timeout, Duration};
use rs_matter::Matter;

use crate::identity::{OUR_NODE_ID, VENDOR_ID};
use crate::provider::PROVIDER_ENDPOINT;
use crate::store::{Identity, Node, Store};
use crate::window::{self, PairingWindow, Secrets};
use crate::{DeviceStatus, NodeId, PairedApp};

const ROOT: u16 = 0;
const FABRIC_LABEL: &str = "MatterForge";
/// Opening and closing a pairing window are commands that must not be replayed later.
const TIMED_MS: u16 = 10_000;

/// How often to look for a device to pair with: for 30 s, not counting the time it takes to try those found.
const BROWSES: usize = 15;
const BROWSE_MS: u32 = 2_000;
const JOIN_WITHIN: Duration = Duration::from_secs(60);
/// Finding the device, the handshake and the answer. A device can have several addresses that do not lead to it from here,
/// and each takes some 10 s to give up on.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);

pub(crate) struct Ctx<'a, C> {
    pub matter: &'a Matter<'a>,
    pub crypto: C,
    pub fabric: NonZeroU8,
    pub identity: Identity,
    pub store: &'a Store,
}

impl<'a, C: Crypto> Ctx<'a, C> {
    /// Joins a device that has a pairing window open. HA or Apple Home has put it on the network before, so there are no
    /// Wi-Fi or Thread credentials to hand over.
    pub async fn pair(&self, code: &str, name: Option<String>) -> Result<Node> {
        let (passcode, filter) = window::parse(code)?;
        let id = self.store.reserve_id()?;
        self.join(passcode, filter, id).await?;

        let name = match name {
            Some(name) => name,
            None => {
                let name = self.product_name(id).await;
                name.unwrap_or_else(|_| format!("Device {id}"))
            }
        };
        let node = Node {
            id,
            name,
            mac: None,
            joined: true,
            firmware: None,
        };
        self.store.add(node.clone())?;

        // What other apps list as the owner of our fabric. Not worth failing for.
        let labelled = self
            .ask(id, async |exchange| {
                let answer = exchange
                    .operational_credentials()
                    .update_fabric_label(ROOT, |req| req.label(FABRIC_LABEL)?.end())
                    .await?;
                let status = answer.response()?.status_code()?;
                answer.complete().await?;
                accepted(status)
            })
            .await;
        if let Err(e) = labelled {
            log::warn!("could not name our fabric on device {id}: {e}");
        }
        Ok(node)
    }

    /// Tries the devices in pairing mode that the code fits, until one lets us in. The first found can be the wrong one: 11
    /// digits fit one device in 16, and Bonjour also lists some that are gone.
    async fn join(&self, passcode: u32, filter: CommissionableFilter, id: NodeId) -> Result<()> {
        let key = CanonPkcSecretKeyRef::try_new(&self.identity.ca_key)?;
        let mut noc_buf = [0; MAX_CERT_TLV_AND_ASN1_LEN];
        let mut issuer = NocGenerator::create(key, &self.identity.root_cert, &[], &mut noc_buf)?;
        let mut buf = [0; MAX_CERT_TLV_LEN];
        let mut commissioner = Commissioner::new(
            self.matter,
            &self.crypto,
            self.fabric,
            &mut issuer,
            &mut buf,
        );
        let options = CommissionOptions {
            // The devices have the example certificates of the CHIP SDK, which prove nothing
            allow_test_attestation: true,
            ..Default::default()
        };

        let query = MdnsBrowseQuery::Commissionable(filter);
        let mut tries = Tries::default();
        let mut last: Option<Error> = None;
        'search: for _ in 0..BROWSES {
            for instance in self.browse(&query).await? {
                if tries.used_up(instance) {
                    continue;
                }
                let joining = async |addr| {
                    let joining =
                        commissioner.commission(addr, passcode, &options, id, VALID_FOREVER, ());
                    timed(JOIN_WITHIN, joining).await
                };
                let e = match self.at_any_address(instance, joining).await {
                    Ok(joined) => {
                        return timed(JOIN_WITHIN, commissioner.complete_via_case(&joined, ()))
                            .await
                            .map_err(|e| {
                                anyhow!(
                                    "the device accepted us, but then could not be reached over the fabric: {}. It \
                                     takes a minute until it can be tried again",
                                    explain(&e)
                                )
                            });
                    }
                    Err(e) => e,
                };
                let code = e.code();
                // What a device said tells more than the silence of another
                if last.is_none() || !(e.is_peer_unresponsive() || code == ErrorCode::NotFound) {
                    last = Some(e);
                }
                // It took the code, so it is the right one
                if code == ErrorCode::Failure {
                    break 'search;
                }
                tries.failed(instance, code);
            }
        }
        let Some(e) = last else {
            bail!(
                "no device with this code is in pairing mode on this network. The code expires after a few minutes: get a \
                 new one with \"Share device\" in the app that has the device{}",
                ipv6_hint()
            );
        };
        Err(match e.code() {
            ErrorCode::Invalid => anyhow!(
                "the device that was found does not accept this pairing code: get a new one with \"Share device\" in the \
                 app that has the device"
            ),
            ErrorCode::Busy => anyhow!("the device is busy with another pairing: try again in a minute"),
            ErrorCode::Failure => anyhow!(
                "the device refused to join. It may be on this fabric already, or on as many as it can"
            ),
            _ => anyhow!("pairing failed: {}", explain(&e)),
        })
    }

    /// Pairs with one device: `joining` gets its addresses in turn, until it answers at one.
    async fn at_any_address<T>(
        &self,
        instance: u64,
        mut joining: impl AsyncFnMut(Address) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let transport = self.matter.transport();
        let addrs = transport.resolve_commissionable_addrs(instance).await;
        let addrs = addrs.inspect_err(|e| log::warn!("no address for {instance:016X}: {e}"))?;
        let mut last = ErrorCode::NotFound.into();
        for addr in addrs {
            log::info!("pairing with {instance:016X} at {addr}");
            match joining(addr).await {
                Err(e) => {
                    log::warn!("pairing with {instance:016X} at {addr} failed: {e}");
                    // Anything but silence would be the same at its other addresses
                    if !e.is_peer_unresponsive() {
                        return Err(e);
                    }
                    last = e;
                }
                joined => return joined,
            }
        }
        Err(last)
    }

    /// The devices in pairing mode that match, by the random id each announces.
    async fn browse(&self, query: &MdnsBrowseQuery) -> Result<Vec<u64>> {
        let mut found = Vec::new();
        self.matter
            .transport()
            .browse(query, BROWSE_MS, |m| {
                if let MdnsBrowseMatch::Commissionable { id } = m {
                    found.push(id);
                }
            })
            .await?;
        Ok(found)
    }

    pub async fn status(&self, id: NodeId) -> Result<DeviceStatus> {
        let vendor_id = self
            .ask(id, async |x| {
                x.basic_information().vendor_id_read(ROOT).await
            })
            .await?;
        let product_id = self
            .ask(id, async |x| {
                x.basic_information().product_id_read(ROOT).await
            })
            .await?;
        let version = self.version(id).await?;
        let updating = self.updating(id).await?;
        Ok(DeviceStatus {
            product_name: self.product_name(id).await?,
            vendor_id,
            product_id,
            version,
            updating,
        })
    }

    /// Downloading, unpacking or installing an update, from anyone.
    pub async fn updating(&self, id: NodeId) -> Result<bool> {
        let state = self
            .ask(id, async |x| {
                let requestor = x.ota_software_update_requestor();
                requestor.update_state_read(ROOT).await
            })
            .await?;
        Ok(!matches!(
            state,
            UpdateStateEnum::Idle | UpdateStateEnum::Unknown
        ))
    }

    async fn product_name(&self, id: NodeId) -> Result<String> {
        self.ask(id, async |x| {
            let info = x.basic_information();
            info.product_name_read_with(ROOT, |v| v.map(str::to_string))
                .await?
        })
        .await
    }

    pub async fn version(&self, id: NodeId) -> Result<u32> {
        self.ask(id, async |x| {
            x.basic_information().software_version_read(ROOT).await
        })
        .await
    }

    /// Tells a device to fetch its update from us. How it goes shows in what the device then asks for.
    pub async fn announce_update(&self, id: NodeId) -> Result<()> {
        self.ask(id, async |x| {
            x.ota_software_update_requestor()
                .announce_ota_provider(ROOT, |req| {
                    req.provider_node_id(OUR_NODE_ID)?
                        .vendor_id(VENDOR_ID)?
                        // Without the delay of up to ten minutes that the other reasons allow
                        .announcement_reason(AnnouncementReasonEnum::UrgentUpdateAvailable)?
                        .metadata_for_node(None)?
                        .endpoint(PROVIDER_ENDPOINT)?
                        .end()
                })
                .await
        })
        .await
    }

    pub async fn open_pairing(&self, id: NodeId, minutes: u8) -> Result<PairingWindow> {
        if !window::MINUTES.contains(&minutes) {
            bail!("a pairing window can be open for 3 to 15 minutes");
        }
        if self.is_pairing(id).await? {
            bail!(
                "a pairing window of this device is open already: use its code, or close it first"
            );
        }
        let vendor_id = self
            .ask(id, async |x| {
                x.basic_information().vendor_id_read(ROOT).await
            })
            .await?;
        let product_id = self
            .ask(id, async |x| {
                x.basic_information().product_id_read(ROOT).await
            })
            .await?;
        let open = StdDuration::from_secs(u64::from(minutes) * 60);
        let secrets = Secrets::new(&self.crypto)?;
        // Made before the window is open, so that it does not promise more time than there is
        let window = secrets.window(vendor_id, product_id, open)?;
        self.ask(id, async |x| {
            invoke_cmd(x, Some(TIMED_MS), |msg| {
                msg.timed_request(true)?
                    .invoke_requests()?
                    .administrator_commissioning_inv()
                    .open_commissioning_window(ROOT)?
                    .commissioning_timeout(open.as_secs() as u16)?
                    .pake_passcode_verifier(OctetStr::new(&secrets.verifier))?
                    .discriminator(secrets.discriminator)?
                    .iterations(secrets.iterations)?
                    .salt(OctetStr::new(&secrets.salt))?
                    .end()?
                    .end()?
                    .end()?
                    .end()
            })
            .await
        })
        .await?;
        Ok(window)
    }

    pub async fn close_pairing(&self, id: NodeId) -> Result<()> {
        if !self.is_pairing(id).await? {
            return Ok(());
        }
        self.ask(id, async |x| {
            invoke_cmd(x, Some(TIMED_MS), |msg| {
                msg.timed_request(true)?
                    .invoke_requests()?
                    .administrator_commissioning_inv()
                    .revoke_commissioning(ROOT)?
                    .end()?
                    .end()
            })
            .await
        })
        .await
    }

    async fn is_pairing(&self, id: NodeId) -> Result<bool> {
        let status = self
            .ask(id, async |x| {
                x.administrator_commissioning()
                    .window_status_read(ROOT)
                    .await
            })
            .await?;
        Ok(status != CommissioningWindowStatusEnum::WindowNotOpen)
    }

    pub async fn paired_with(&self, id: NodeId) -> Result<Vec<PairedApp>> {
        let ours = self.fabric_on_device(id).await?;
        self.ask(id, async |x| {
            read_attr_with(
                x,
                |msg| {
                    msg.attr_requests()?
                        .operational_credentials_read()
                        .fabrics(ROOT)?
                        .end()?
                        // All of them, not only ours
                        .fabric_filtered(false)?
                        .end()
                },
                |fabrics| {
                    TLVArray::<FabricDescriptorStruct<'_>>::from_tlv(&fabrics?)?
                        .iter()
                        .map(|fabric| {
                            let fabric = fabric?;
                            Ok(PairedApp {
                                vendor_id: fabric.vendor_id()?,
                                label: fabric.label()?.to_string(),
                                ours: fabric.fabric_index()? == Some(ours),
                            })
                        })
                        .collect()
                },
            )
            .await?
        })
        .await
    }

    async fn fabric_on_device(&self, id: NodeId) -> Result<u8> {
        self.ask(id, async |x| {
            let credentials = x.operational_credentials();
            credentials.current_fabric_index_read(ROOT).await
        })
        .await
    }

    /// Takes the device off our fabric; it stays with HA and others.
    pub async fn leave(&self, id: NodeId) -> Result<()> {
        let index = self.fabric_on_device(id).await?;
        self.ask(id, async |x| {
            let answer = x
                .operational_credentials()
                .remove_fabric(ROOT, |req| req.fabric_index(index)?.end())
                .await?;
            let status = answer.response()?.status_code()?;
            // The session is gone with the fabric, so nobody may be there for our last message
            let _ = answer.complete().await;
            accepted(status)
        })
        .await?;
        self.drop_session(id);
        Ok(())
    }

    /// One exchange with a device. A session that the device no longer knows, because it restarted, looks like silence, so
    /// that is followed by a second try with a new one.
    async fn ask<T>(
        &self,
        id: NodeId,
        talk: impl AsyncFn(Exchange<'a>) -> Result<T, Error>,
    ) -> Result<T> {
        let once = async || {
            let exchange = Exchange::initiate(self.matter, &self.crypto, self.fabric, id).await?;
            talk(exchange).await
        };
        let had_session = self.matter.with_state(|state| {
            let session = state.sessions.get_for_node(self.fabric, id);
            session.is_some()
        });
        let mut answer = timed(ANSWER_WITHIN, once()).await;
        if had_session && answer.as_ref().is_err_and(is_lost_session) {
            log::info!("device {id} does not answer, trying a new session");
            self.drop_session(id);
            answer = timed(ANSWER_WITHIN, once()).await;
        }
        if answer.as_ref().is_err_and(is_lost_session) {
            self.drop_session(id);
        }
        answer
            .map_err(|e| anyhow!("{}", explain(&e)))
            .with_context(|| format!("asking device {id}"))
    }

    fn drop_session(&self, id: NodeId) {
        self.matter
            .with_state(|state| state.sessions.remove_case_for_peer(self.fabric, id));
        self.matter.transport().notify_session_removed();
    }
}

/// Which devices not to try again in one search.
#[derive(Default)]
struct Tries(HashMap<u64, u8>);

impl Tries {
    /// One that is silent or cannot be resolved may just have been announced, or be a leftover of one that is gone.
    const SILENT: u8 = 3;

    fn used_up(&self, instance: u64) -> bool {
        self.0.get(&instance).is_some_and(|n| *n >= Self::SILENT)
    }

    fn failed(&mut self, instance: u64, code: ErrorCode) {
        let tries = self.0.entry(instance).or_default();
        *tries += match code {
            ErrorCode::Busy => 0,
            ErrorCode::NotFound | ErrorCode::TxTimeout | ErrorCode::RxTimeout => 1,
            // It refused the code: a device allows 20 wrong ones
            _ => Self::SILENT,
        };
    }
}

fn accepted(status: NodeOperationalCertStatusEnum) -> Result<(), Error> {
    match status {
        NodeOperationalCertStatusEnum::OK => Ok(()),
        status => {
            log::warn!("the device refused: {status:?}");
            Err(ErrorCode::Failure.into())
        }
    }
}

fn is_lost_session(e: &Error) -> bool {
    e.is_peer_unresponsive() || e.code() == ErrorCode::NoSession
}

async fn timed<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    with_timeout(limit, work)
        .await
        .unwrap_or_else(|_| Err(ErrorCode::RxTimeout.into()))
}

fn ipv6_hint() -> &'static str {
    if lan_has_ipv6() {
        ""
    } else {
        ". This computer has no IPv6 on its network: turn it on to reach Thread devices"
    }
}

/// Only the code: the text of an error has a backtrace.
fn explain(e: &Error) -> String {
    match e.code() {
        ErrorCode::NotFound => format!("it was not found on this network{}", ipv6_hint()),
        ErrorCode::TxTimeout | ErrorCode::RxTimeout => format!("it does not answer{}", ipv6_hint()),
        code => format!("Matter error {code:?}"),
    }
}

/// Whether the network of this computer has IPv6, which Thread devices need. Tunnels do not count: a VPN mostly has an
/// IPv6 address, but does not lead to the devices.
fn lan_has_ipv6() -> bool {
    let Ok(all) = if_addrs::get_if_addrs() else {
        return true;
    };
    all.iter().any(|v4| {
        !v4.is_loopback()
            && !v4.is_p2p
            && v4.ip().is_ipv4()
            && all.iter().any(|v6| v6.name == v4.name && v6.ip().is_ipv6())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_device_is_tried_again_and_one_that_refuses_is_not() {
        let mut tries = Tries::default();
        for code in [ErrorCode::Busy, ErrorCode::NotFound, ErrorCode::TxTimeout] {
            tries.failed(1, code);
            assert!(!tries.used_up(1), "{code:?}");
        }
        tries.failed(1, ErrorCode::RxTimeout);
        assert!(tries.used_up(1));

        tries.failed(2, ErrorCode::Invalid);
        assert!(tries.used_up(2));
        assert!(!tries.used_up(3));
    }
}
