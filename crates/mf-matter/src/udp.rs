//! The UDP socket Matter runs over: IPv6 and IPv4 in one, which rs-matter's own does not manage on macOS.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};

use async_io::Async;
use rs_matter::error::{Error, ErrorCode};
use rs_matter::transport::network::{Address, NetworkReceive, NetworkSend};
use socket2::{Domain, Protocol, Socket, Type};

pub(crate) struct Udp(Async<UdpSocket>);

impl Udp {
    /// `port` 0: any that is free.
    pub fn bind(port: u16) -> std::io::Result<Self> {
        let v6 = || {
            let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
            socket.set_only_v6(false)?;
            socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
            Ok::<_, std::io::Error>(socket)
        };
        let socket = v6().or_else(|e| {
            log::warn!("no IPv6 ({e}): Thread devices cannot be reached");
            let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
            socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
            Ok::<_, std::io::Error>(socket)
        })?;
        Async::new_nonblocking(socket.into()).map(Self)
    }

    pub fn port(&self) -> std::io::Result<u16> {
        Ok(self.0.get_ref().local_addr()?.port())
    }
}

impl NetworkSend for &Udp {
    async fn send_to(&mut self, data: &[u8], addr: Address) -> Result<(), Error> {
        let addr = match addr.udp().ok_or(ErrorCode::NoNetworkInterface)? {
            // Linux takes a plain IPv4 address too, macOS and Windows do not
            SocketAddr::V4(v4) if self.0.get_ref().local_addr()?.is_ipv6() => {
                SocketAddrV6::new(v4.ip().to_ipv6_mapped(), v4.port(), 0, 0).into()
            }
            addr => addr,
        };
        self.0.send_to(data, addr).await?;
        Ok(())
    }
}

impl NetworkReceive for &Udp {
    async fn wait_available(&mut self) -> Result<(), Error> {
        (&self.0).wait_available().await
    }

    async fn recv_from(&mut self, buffer: &mut [u8]) -> Result<(usize, Address), Error> {
        NetworkReceive::recv_from(&mut &self.0, buffer).await
    }
}
