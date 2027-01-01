//! Finding devices, and being found by them when they fetch an update.

use rs_matter::crypto::Crypto;
use rs_matter::error::Error;
use rs_matter::utils::timers::{Duration, Timer};
use rs_matter::Matter;

/// Well below the 5 s that a search for a device takes. Bonjour refuses our name for a moment if we had it just before.
const RETRY: Duration = Duration::from_secs(1);

/// Never returns: without mDNS, open sessions still work, and an interface can come back.
pub(crate) async fn run<C: Crypto>(matter: &Matter<'_>, crypto: &C) {
    loop {
        match serve(matter, crypto).await {
            Ok(()) => log::warn!("mDNS stopped, starting it again"),
            Err(e) => log::warn!("mDNS failed ({e}), starting it again"),
        }
        Timer::after(RETRY).await;
        matter.transport().notify_mdns_changed();
    }
}

/// The system's own responder has port 5353.
#[cfg(target_os = "macos")]
async fn serve<C: Crypto>(matter: &Matter<'_>, _crypto: &C) -> Result<(), Error> {
    rs_matter::transport::network::mdns::astro::AstroMdns::new()
        .run(matter)
        .await
}

#[cfg(not(target_os = "macos"))]
async fn serve<C: Crypto>(matter: &Matter<'_>, crypto: &C) -> Result<(), Error> {
    use std::net::{SocketAddr, UdpSocket};

    use rs_matter::transport::network::mdns::builtin::{BuiltinMdns, Host};
    use rs_matter::transport::network::mdns::{
        MDNS_IPV4_BROADCAST_ADDR, MDNS_IPV6_BROADCAST_ADDR, MDNS_SOCKET_DEFAULT_BIND_ADDR,
    };
    use socket2::{Domain, Protocol, Socket, Type};

    let lan = interface::pick(
        &if_addrs::get_if_addrs()?,
        interface::default_route().as_deref(),
    )
    .ok_or_else(|| std::io::Error::other("no network interface with an IPv4 address"))?;
    log::info!("mDNS on {} ({}, {:?})", lan.name, lan.ipv4, lan.ipv6);

    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    // Avahi has the port too
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    socket.set_only_v6(false)?;
    socket.bind(&SocketAddr::from(MDNS_SOCKET_DEFAULT_BIND_ADDR).into())?;
    let socket = async_io::Async::<UdpSocket>::new_nonblocking(socket.into())?;
    if let Err(e) = socket
        .get_ref()
        .join_multicast_v6(&MDNS_IPV6_BROADCAST_ADDR, lan.index)
    {
        log::warn!("no IPv6 multicast on {}: {e}", lan.name);
    }
    socket
        .get_ref()
        .join_multicast_v4(&MDNS_IPV4_BROADCAST_ADDR, &lan.ipv4)?;

    // Two hosts with one name would answer for each other
    let hostname = matter.with_state(|state| {
        let fabric = state.fabrics.iter().next();
        let fabric = fabric.map_or(0, |f| f.compressed_fabric_id());
        format!("matterforge-{fabric:016x}-{}", matter.port())
    });
    BuiltinMdns::new()
        .run(
            &socket,
            &socket,
            &Host {
                hostname: &hostname,
                ip: lan.ipv4,
                ipv6: &lan.ipv6,
            },
            Some(lan.ipv4),
            Some(lan.index),
            matter,
            crypto,
        )
        .await
}

#[cfg(not(target_os = "macos"))]
mod interface {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use if_addrs::{IfAddr, Interface};

    pub struct Lan {
        pub name: String,
        pub index: u32,
        pub ipv4: Ipv4Addr,
        pub ipv6: Vec<Ipv6Addr>,
    }

    /// The interface of the default route, which at home leads to the devices. Else the first with IPv6 as well as IPv4:
    /// bridges of containers mostly have IPv4 only.
    pub fn pick(all: &[Interface], default_route: Option<&str>) -> Option<Lan> {
        let lan = |name: &str| {
            let addrs = || all.iter().filter(|i| i.name == name && !i.is_loopback());
            Some(Lan {
                name: name.into(),
                index: addrs().find_map(|i| i.index)?,
                ipv4: addrs().find_map(|i| match &i.addr {
                    IfAddr::V4(a) => Some(a.ip),
                    IfAddr::V6(_) => None,
                })?,
                ipv6: addrs()
                    .filter_map(|i| match &i.addr {
                        IfAddr::V6(a) => Some(a.ip),
                        IfAddr::V4(_) => None,
                    })
                    .collect(),
            })
        };
        default_route.and_then(lan).or_else(|| {
            let mut others: Vec<Lan> = all.iter().filter_map(|i| lan(&i.name)).collect();
            others.sort_by_key(|l| l.ipv6.is_empty());
            others.into_iter().next()
        })
    }

    pub fn default_route() -> Option<String> {
        default_route_in(&std::fs::read_to_string("/proc/net/route").ok()?)
    }

    /// Columns: interface, destination, gateway, flags, refcount, use, metric, mask.
    fn default_route_in(table: &str) -> Option<String> {
        table
            .lines()
            .skip(1)
            .map(|line| line.split_whitespace().collect::<Vec<_>>())
            .filter(|f| f.get(1) == Some(&"00000000") && f.get(7) == Some(&"00000000"))
            .min_by_key(|f| f[6].parse::<u32>().unwrap_or(u32::MAX))
            .map(|f| f[0].to_string())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_default_route_with_the_lowest_metric_wins() {
            let table = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                         wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\n\
                         eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\n\
                         eth0\t0001A8C0\t00000000\t0001\t0\t0\t10\t00FFFFFF\n";
            assert_eq!(default_route_in(table).as_deref(), Some("eth0"));
            assert_eq!(default_route_in("Iface\n"), None);
        }
    }
}
