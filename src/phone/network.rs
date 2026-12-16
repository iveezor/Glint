use std::{
    net::{IpAddr, Ipv4Addr},
    os::windows::io::AsRawSocket,
};
use windows::Win32::{
    Foundation::ERROR_BUFFER_OVERFLOW,
    NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
    Networking::WinSock::*,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub ip: Ipv4Addr,
    pub prefix: u8,
    pub kind: &'static str,
}
impl Link {
    pub fn accepts(self, peer: IpAddr) -> bool {
        let IpAddr::V4(ip) = peer else { return false };
        #[cfg(test)]
        if self.ip.is_loopback() {
            return ip == self.ip;
        }
        if !(1..=32).contains(&self.prefix) || !ip.is_private() || !self.ip.is_private() {
            return false;
        }
        let mask = u32::MAX << (32 - self.prefix);
        (u32::from(ip) ^ u32::from(self.ip)) & mask == 0
    }
}

// Do this off the UI thread and never bind a wildcard adapter, including
// when there are no suitable interfaces or a VPN owns the default route.
pub fn links() -> Vec<Link> {
    let mut found = vec![];
    let mut size = 16384u32;
    for _ in 0..3 {
        if size == 0 || size > 4 * 1024 * 1024 {
            break;
        }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let mut adapter = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        unsafe {
            let status = GetAdaptersAddresses(
                AF_INET.0 as u32,
                GAA_FLAG_INCLUDE_GATEWAYS
                    | GAA_FLAG_SKIP_ANYCAST
                    | GAA_FLAG_SKIP_MULTICAST
                    | GAA_FLAG_SKIP_DNS_SERVER,
                None,
                Some(adapter),
                &mut size,
            );
            if status == ERROR_BUFFER_OVERFLOW.0 {
                continue;
            }
            if status != 0 {
                break;
            }
            while let Some(a) = adapter.as_ref() {
                adapter = a.Next;
                let wifi = a.IfType == IF_TYPE_IEEE80211;
                if a.OperStatus != IfOperStatusUp || (!wifi && a.IfType != IF_TYPE_ETHERNET_CSMACD)
                {
                    continue;
                }
                let mut addr = a.FirstUnicastAddress;
                while let Some(u) = addr.as_ref() {
                    addr = u.Next;
                    if u.DadState != IpDadStatePreferred
                        || u.Address.iSockaddrLength < size_of::<SOCKADDR_IN>() as i32
                    {
                        continue;
                    }
                    let Some(raw) = u.Address.lpSockaddr.cast::<SOCKADDR_IN>().as_ref() else {
                        continue;
                    };
                    if raw.sin_family != AF_INET {
                        continue;
                    }
                    let ip = Ipv4Addr::from(raw.sin_addr.S_un.S_addr.to_ne_bytes());
                    if ip.is_private() && (1..=30).contains(&u.OnLinkPrefixLength) {
                        found.push((
                            (a.FirstGatewayAddress.is_null(), !wifi, a.Ipv4Metric),
                            Link {
                                ip,
                                prefix: u.OnLinkPrefixLength,
                                kind: if wifi { "Wi-Fi" } else { "Ethernet" },
                            },
                        ));
                    }
                }
            }
        }
        break;
    }
    found.sort_by_key(|v| v.0);
    let mut out = vec![];
    for (_, link) in found {
        if !out.contains(&link) {
            out.push(link);
        }
    }
    out
}

pub fn poll(socket: &impl AsRawSocket, write: bool) -> WSAPOLLFD {
    WSAPOLLFD {
        fd: SOCKET(socket.as_raw_socket() as usize),
        events: if write { POLLWRNORM } else { POLLRDNORM },
        ..Default::default()
    }
}
pub fn wait(fds: &mut [WSAPOLLFD], ms: i32) -> bool {
    unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, ms) >= 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_selected_private_subnet() {
        let link = Link {
            ip: Ipv4Addr::new(192, 168, 12, 21),
            prefix: 24,
            kind: "Wi-Fi",
        };
        assert!(link.accepts("192.168.12.50".parse().unwrap()));
        for ip in [
            "192.168.13.50",
            "127.0.0.1",
            "::1",
            "10.0.0.1",
            "203.0.113.1",
        ] {
            assert!(!link.accepts(ip.parse().unwrap()));
        }
        assert!(!Link { prefix: 0, ..link }.accepts("192.168.12.50".parse().unwrap()));
        assert!(links().iter().all(|l| l.ip.is_private()));
    }
}
