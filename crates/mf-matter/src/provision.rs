//! Devices that are flashed here get a membership of our fabric right away. They take it up once another app has put them
//! on the network (firmware: `own_fabric.h`), and we look for them until then.

use anyhow::{bail, Result};
use rs_matter::crypto::Crypto;
use rs_matter::transport::network::mdns::{MdnsBrowseMatch, MdnsBrowseQuery};
use rs_matter::utils::timers::{Duration, Timer};

use crate::devices::Ctx;
use crate::identity::{self, OUR_NODE_ID};
use crate::NodeId;

const LOOK_EVERY: Duration = Duration::from_secs(10);
const BROWSE_MS: u32 = 2_000;
const FORMAT: u8 = 1;

/// What a device needs to be part of the fabric. We do not keep it.
#[derive(Clone, PartialEq, Eq)]
pub struct Provisioned {
    pub id: NodeId,
    /// For `mf/fabric` in its factory data. Has its private key, so it is as secret as that.
    pub identity: Vec<u8>,
}

impl<C: Crypto> Ctx<'_, C> {
    /// `mac` tells the boards apart: one that is flashed again stays the same device.
    pub fn provision(&self, mac: &str, name: &str) -> Result<Provisioned> {
        let mac = mac.replace([':', '-'], "").to_lowercase();
        if mac.len() != 12 || !mac.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("{mac} is not a MAC address");
        }
        let id = self.store.provision(&mac, name)?;
        let issued = identity::issue(
            &self.crypto,
            &self.identity.ca_key,
            &self.identity.root_cert,
            id,
        )?;
        let root_cert = &self.identity.root_cert;

        let mut out = vec![FORMAT];
        out.extend(issued.public_key);
        out.extend(issued.key);
        out.extend(&self.identity.ipk);
        out.extend(OUR_NODE_ID.to_le_bytes());
        out.extend(u16::try_from(root_cert.len())?.to_le_bytes());
        out.extend(root_cert);
        out.extend(issued.cert);
        Ok(Provisioned { id, identity: out })
    }

    /// Never returns.
    pub async fn watch_provisioned(&self) {
        loop {
            if self.store.nodes().iter().any(|n| !n.joined) {
                if let Err(e) = self.look_for_provisioned().await {
                    log::warn!("looking for new devices: {e:#}");
                }
            }
            Timer::after(LOOK_EVERY).await;
        }
    }

    async fn look_for_provisioned(&self) -> Result<()> {
        let ours = self.matter.with_state(|state| {
            let fabric = state.fabrics.iter().next();
            fabric.map(|f| f.compressed_fabric_id())
        });
        let query = MdnsBrowseQuery::Operational {
            compressed_fabric_id: ours,
        };
        let mut announced = Vec::new();
        self.matter
            .transport()
            .browse(&query, BROWSE_MS, |m| {
                if let MdnsBrowseMatch::Operational { node_id, .. } = m {
                    announced.push(node_id);
                }
            })
            .await?;
        for node in self.store.nodes() {
            if node.joined || !announced.contains(&node.id) {
                continue;
            }
            // A border router announces a device for hours after it was erased
            match self.version(node.id).await {
                Ok(_) => {
                    log::info!("\"{}\" joined as {}", node.name, node.id);
                    self.store.set_joined(node.id)?;
                }
                Err(e) => log::info!("\"{}\" is announced, but: {e:#}", node.name),
            }
        }
        Ok(())
    }
}
