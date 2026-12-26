use super::Status;
use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{net::UdpSocket, time::timeout};

#[cfg(any(target_os = "linux", test))]
fn linux_route(table: &str) -> Option<Ipv4Addr> {
    table
        .lines()
        .filter_map(|line| {
            let f: Vec<_> = line.split_whitespace().collect();
            if f.len() < 8
                || f[1] != "00000000"
                || f[7] != "00000000"
                || u16::from_str_radix(f[3], 16).ok()? & 3 != 3
            {
                return None;
            }
            let ip = Ipv4Addr::from(u32::from_str_radix(f[2], 16).ok()?.to_le_bytes());
            (!ip.is_unspecified()).then_some((f[6].parse::<u32>().ok()?, ip))
        })
        .min()
        .map(|(_, ip)| ip)
}

#[cfg(any(windows, test))]
fn windows_route(table: &str) -> Option<Ipv4Addr> {
    table
        .lines()
        .filter_map(|line| {
            let f: Vec<_> = line.split_whitespace().collect();
            if f.len() != 5 || f[..2] != ["0.0.0.0", "0.0.0.0"] {
                return None;
            }
            let ip = f[2].parse::<Ipv4Addr>().ok()?;
            (!ip.is_unspecified()).then_some((f[4].parse::<u32>().ok()?, ip))
        })
        .min()
        .map(|(_, ip)| ip)
}

pub(super) async fn gateway() -> Option<SocketAddr> {
    #[cfg(target_os = "linux")]
    let ip = linux_route(&tokio::fs::read_to_string("/proc/net/route").await.ok()?)?;
    #[cfg(windows)]
    let ip = {
        let output = tokio::process::Command::new("route.exe")
            .args(["print", "-4", "0.0.0.0"])
            .creation_flags(0x08000000)
            .kill_on_drop(true)
            .output()
            .await
            .ok()?;
        windows_route(&String::from_utf8_lossy(&output.stdout))?
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let ip = None::<Ipv4Addr>?;
    Some((ip, 5351).into())
}

pub(super) struct Router {
    socket: UdpSocket,
    port: u16,
    suggested: u16,
    nonce: Option<[u8; 12]>,
    local: Ipv4Addr,
}

fn pcp_request(
    local: Ipv4Addr,
    nonce: [u8; 12],
    port: u16,
    suggested: u16,
    lifetime: u32,
) -> [u8; 60] {
    let mut b = [0; 60];
    b[..2].copy_from_slice(&[2, 1]);
    b[4..8].copy_from_slice(&lifetime.to_be_bytes());
    b[8..24].copy_from_slice(&local.to_ipv6_mapped().octets());
    b[24..36].copy_from_slice(&nonce);
    b[36] = 6;
    b[40..42].copy_from_slice(&port.to_be_bytes());
    b[42..44].copy_from_slice(&suggested.to_be_bytes());
    b
}

fn pmp_request(port: u16, suggested: u16, lifetime: u32) -> [u8; 12] {
    let mut b = [0; 12];
    b[1] = 2;
    b[4..6].copy_from_slice(&port.to_be_bytes());
    if lifetime != 0 {
        b[6..8].copy_from_slice(&suggested.to_be_bytes());
    }
    b[8..].copy_from_slice(&lifetime.to_be_bytes());
    b
}

fn result(code: u16) -> Result<(), String> {
    match code {
        0 => Ok(()),
        1 => Err("unsupported version".into()),
        2 => Err("router denied permission".into()),
        _ => Err(format!("router rejected request (code {code})")),
    }
}
fn pcp_response(b: &[u8], req: &[u8; 60]) -> Result<(Ipv4Addr, u16, u32), String> {
    if b.starts_with(&[0, 129, 0, 1]) {
        return Err("unsupported version".into());
    }
    if b.len() < 24 || !b.starts_with(&[2, 129]) {
        return Err("invalid MAP response".into());
    }
    result(b[3].into())?;
    if b.len() < 60
        || b[24..42] != req[24..42]
        || b[44..56] != [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255]
    {
        return Err("invalid IPv4 MAP response".into());
    }
    Ok((
        Ipv4Addr::new(b[56], b[57], b[58], b[59]),
        u16::from_be_bytes([b[42], b[43]]),
        u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
    ))
}
fn pmp_header(b: &[u8], op: u8) -> Result<(), String> {
    if b.len() < 8 || !b.starts_with(&[0, 128 | op]) {
        return Err("invalid router response".into());
    }
    result(u16::from_be_bytes([b[2], b[3]]))
}
fn pmp_address(b: &[u8]) -> Result<Ipv4Addr, String> {
    pmp_header(b, 0)?;
    if b.len() != 12 {
        return Err("missing external address".into());
    }
    Ok(Ipv4Addr::new(b[8], b[9], b[10], b[11]))
}
fn pmp_mapping(b: &[u8], port: u16) -> Result<(u16, u32), String> {
    pmp_header(b, 2)?;
    if b.len() != 16 || b[8..10] != port.to_be_bytes() {
        return Err("invalid TCP mapping".into());
    }
    Ok((
        u16::from_be_bytes([b[10], b[11]]),
        u32::from_be_bytes([b[12], b[13], b[14], b[15]]),
    ))
}

impl Router {
    pub(super) async fn new(addr: SocketAddr, port: u16, pcp: bool) -> Result<Self, String> {
        let socket = UdpSocket::bind("0.0.0.0:0")
            .await
            .map_err(|e| e.to_string())?;
        socket.connect(addr).await.map_err(|e| e.to_string())?;
        let SocketAddr::V4(local) = socket.local_addr().map_err(|e| e.to_string())? else {
            return Err("no IPv4 route".into());
        };
        let nonce = if pcp {
            let mut nonce = [0; 12];
            getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
            Some(nonce)
        } else {
            None
        };
        Ok(Self {
            socket,
            port,
            suggested: port,
            nonce,
            local: *local.ip(),
        })
    }
    async fn exchange(&self, req: &[u8], delays: &[u64]) -> Result<Vec<u8>, String> {
        let mut buf = [0; 1101];
        for &ms in delays {
            self.socket.send(req).await.map_err(|e| e.to_string())?;
            if let Ok(reply) = timeout(Duration::from_millis(ms), async {
                loop {
                    let n = self
                        .socket
                        .recv(&mut buf)
                        .await
                        .map_err(|_| "no response")?;
                    if n >= 2 && buf[1] == req[1] | 128 {
                        return Ok::<_, String>(buf[..n].to_vec());
                    }
                }
            })
            .await
            {
                return reply;
            }
        }
        Err("no response".into())
    }
    pub(super) async fn map(&mut self) -> Result<Status, String> {
        let delays = &[250, 500, 1000];
        let (method, ip, port, lifetime) = if let Some(nonce) = self.nonce {
            let req = pcp_request(self.local, nonce, self.port, self.suggested, 3600);
            let (ip, port, life) = pcp_response(&self.exchange(&req, delays).await?, &req)?;
            ("pcp", ip, port, life)
        } else {
            let ip = pmp_address(&self.exchange(&[0, 0], &[250, 500]).await?)?;
            let req = pmp_request(self.port, self.suggested, 3600);
            let (port, life) = pmp_mapping(&self.exchange(&req, delays).await?, self.port)?;
            ("nat-pmp", ip, port, life)
        };
        if port == 0 || lifetime == 0 {
            return Err("router granted no lease".into());
        }
        self.suggested = port;
        Ok(Status::mapped(method, port, lifetime, Ok(ip)))
    }
    pub(super) async fn delete(&self) {
        if let Some(nonce) = self.nonce {
            let _ = self
                .exchange(
                    &pcp_request(self.local, nonce, self.port, self.suggested, 0),
                    &[250, 500],
                )
                .await;
        } else {
            let _ = self
                .exchange(&pmp_request(self.port, 0, 0), &[250, 500])
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_routes() {
        let table = "eth0 00000000 0100000A 0003 0 0 100 00000000
 wlan0 00000000 0101A8C0 0003 0 0 5 00000000
 eth1 00000000 0200000A 0002 0 0 1 00000000";
        assert_eq!(linux_route(table), Some(Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(
            windows_route(
                "0.0.0.0 0.0.0.0 10.0.0.1 10.0.0.2 20\n 0.0.0.0 0.0.0.0 10.0.1.1 10.0.1.2 5"
            ),
            Some(Ipv4Addr::new(10, 0, 1, 1))
        );
    }
    #[test]
    fn pcp_packets() {
        let req = pcp_request(Ipv4Addr::LOCALHOST, [9; 12], 1234, 1234, 3600);
        assert_eq!(req[..8], [2, 1, 0, 0, 0, 0, 14, 16]);
        assert_eq!(
            req[8..24],
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 127, 0, 0, 1]
        );
        assert_eq!(req[24..36], [9; 12]);
        assert_eq!(req[36..44], [6, 0, 0, 0, 4, 210, 4, 210]);
        assert_eq!(req[44..], [0; 16]);
        let mut b = req;
        b[1] = 129;
        b[44..].copy_from_slice(&req[8..24]);
        assert_eq!(
            pcp_response(&b, &req).unwrap(),
            (Ipv4Addr::LOCALHOST, 1234, 3600)
        );
        b[24] = 0;
        assert!(pcp_response(&b, &req).is_err());
        b[3] = 1;
        assert_eq!(
            pcp_response(&b[..24], &req).unwrap_err(),
            "unsupported version"
        );
        assert!(pcp_response(&[0, 129, 0, 1, 0, 0, 0, 0], &req).is_err());
    }
    #[test]
    fn pmp_packets() {
        assert_eq!(
            pmp_request(1234, 1234, 3600),
            [0, 2, 0, 0, 4, 210, 4, 210, 0, 0, 14, 16]
        );
        assert_eq!(
            pmp_address(&[0, 128, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]).unwrap(),
            Ipv4Addr::new(1, 2, 3, 4)
        );
        assert_eq!(
            pmp_mapping(&[0, 130, 0, 0, 0, 0, 0, 0, 4, 210, 1, 0, 0, 0, 0, 60], 1234).unwrap(),
            (256, 60)
        );
        assert!(pmp_mapping(&[0, 130, 0, 2, 0, 0, 0, 0], 1234).is_err());
    }
    #[tokio::test]
    async fn udp_renew_and_delete() {
        for pcp in [true, false] {
            let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let mut router = Router::new(server.local_addr().unwrap(), 1234, pcp)
                .await
                .unwrap();
            let mock = tokio::spawn(async move {
                let mut b = [0; 60];
                let mut nonce = None;
                for (suggested, life) in [(1234u16, 3600u32), (5678, 3600), (5678, 0)] {
                    if !pcp && life != 0 {
                        let (n, peer) = server.recv_from(&mut b).await.unwrap();
                        assert_eq!(&b[..n], &[0, 0]);
                        server
                            .send_to(&[0, 128, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4], peer)
                            .await
                            .unwrap();
                    }
                    let (n, peer) = server.recv_from(&mut b).await.unwrap();
                    if pcp {
                        assert_eq!(n, 60);
                        assert_eq!(b[4..8], life.to_be_bytes());
                        assert_eq!(b[42..44], suggested.to_be_bytes());
                        assert_eq!(nonce.get_or_insert(b[24..36].to_vec()), &b[24..36]);
                        b[1] = 129;
                        b[8..24].fill(0);
                        b[42..44].copy_from_slice(&5678u16.to_be_bytes());
                        b[54..].copy_from_slice(&[255, 255, 1, 2, 3, 4]);
                        b[4..8].copy_from_slice(&life.min(120).to_be_bytes());
                        server.send_to(&b, peer).await.unwrap();
                    } else {
                        assert_eq!(b[..n], pmp_request(1234, suggested, life));
                        server
                            .send_to(
                                &[
                                    0,
                                    130,
                                    0,
                                    0,
                                    0,
                                    0,
                                    0,
                                    0,
                                    4,
                                    210,
                                    22,
                                    46,
                                    0,
                                    0,
                                    0,
                                    life.min(120) as u8,
                                ],
                                peer,
                            )
                            .await
                            .unwrap();
                    }
                }
            });
            for _ in 0..2 {
                let state = router.map().await.unwrap();
                assert_eq!(state.port, Some(5678));
                assert_eq!(state.renew, Duration::from_secs(60));
                assert_eq!(state.ip, Some(Ipv4Addr::new(1, 2, 3, 4)));
            }
            router.delete().await;
            timeout(Duration::from_secs(2), mock)
                .await
                .unwrap()
                .unwrap();
        }
    }
}
