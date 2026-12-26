mod udp;
use reqwest::{Client, Url};
use std::{
    net::{Ipv4Addr, UdpSocket},
    time::Duration,
};
use tokio::{
    sync::{oneshot, watch},
    time::{sleep, timeout},
};

const IP: &str = "urn:schemas-upnp-org:service:WANIPConnection:";
const PPP: &str = "urn:schemas-upnp-org:service:WANPPPConnection:";

fn location(packet: &str) -> Option<Url> {
    packet.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if key.trim().eq_ignore_ascii_case("location") {
            Url::parse(value.trim()).ok()
        } else {
            None
        }
    })
}

// Read the small subset of XML used by IGD, ignoring namespace prefixes.
fn elements<'a>(xml: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    let mut rest = xml;
    std::iter::from_fn(move || loop {
        let (_, after) = rest.split_once('<')?;
        let (head, body) = after.split_once('>')?;
        rest = body;
        let tag = head.split_whitespace().next().unwrap_or("");
        if tag.starts_with('/') || head.ends_with('/') || tag.rsplit(':').next() != Some(name) {
            continue;
        }
        let (value, tail) = body.split_once(&format!("</{tag}>"))?;
        rest = tail;
        return Some(value.trim());
    })
}
fn description(xml: &str, base: &Url) -> Option<(String, Url)> {
    let base = elements(xml, "URLBase")
        .next()
        .and_then(|s| base.join(s).ok())
        .unwrap_or_else(|| base.clone());
    elements(xml, "service").find_map(|s| {
        let kind = elements(s, "serviceType").next()?;
        kind.strip_prefix(IP)
            .or_else(|| kind.strip_prefix(PPP))?
            .parse::<u16>()
            .ok()?;
        let path = elements(s, "controlURL").next()?.replace("&amp;", "&");
        Some((kind.to_owned(), base.join(&path).ok()?))
    })
}
fn external(xml: &str) -> Option<Ipv4Addr> {
    elements(xml, "NewExternalIPAddress").next()?.parse().ok()
}
fn fault(xml: &str) -> Option<(u16, String)> {
    let code = elements(xml, "errorCode").next()?.parse().ok()?;
    let message = elements(xml, "errorDescription")
        .next()
        .unwrap_or("Request rejected");
    Some((code, format!("UPnP error {code}: {message}")))
}

async fn body(mut response: reqwest::Response) -> Result<String, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Incomplete router response.")?
    {
        if bytes.len() + chunk.len() > 512 * 1024 {
            return Err("Router response too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

struct Gateway {
    client: Client,
    url: Url,
    service: String,
    local: Ipv4Addr,
    port: u16,
}
async fn discover(port: u16) -> Result<Gateway, String> {
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(900))
        .build()
        .map_err(|e| e.to_string())?;
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    socket.set_nonblocking(true).map_err(|e| e.to_string())?;
    let socket = tokio::net::UdpSocket::from_std(socket).map_err(|e| e.to_string())?;
    let dst = "239.255.255.250:1900";
    for target in [
        "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
        &format!("{IP}1"),
        &format!("{PPP}1"),
        "ssdp:all",
    ] {
        let msg=format!("M-SEARCH * HTTP/1.1\r\nHOST: {dst}\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {target}\r\n\r\n");
        socket
            .send_to(msg.as_bytes(), dst)
            .await
            .map_err(|e| format!("UPnP discovery failed: {e}"))?;
    }
    let mut buf = [0; 8192];
    let mut seen = std::collections::HashSet::new();
    let end = tokio::time::Instant::now() + Duration::from_millis(1250);
    while let Ok(Ok((n, peer))) = tokio::time::timeout_at(end, socket.recv_from(&mut buf)).await {
        let Some(base) = location(&String::from_utf8_lossy(&buf[..n])) else {
            continue;
        };
        // Keep HTTP requests on the responding device, including after URLBase resolution.
        let valid = |url: &Url| {
            url.scheme() == "http"
                && url.host_str() == Some(peer.ip().to_string().as_str())
                && !peer.ip().is_loopback()
        };
        if !valid(&base) || !seen.insert(base.clone()) {
            continue;
        }
        let Ok(response) = client.get(base.clone()).send().await else {
            continue;
        };
        let Ok(xml) = body(response).await else {
            continue;
        };
        let Some((service, url)) = description(&xml, &base) else {
            continue;
        };
        if !valid(&url) {
            continue;
        }
        let route = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
        route.connect(peer).map_err(|e| e.to_string())?;
        if let Ok(std::net::SocketAddr::V4(addr)) = route.local_addr() {
            return Ok(Gateway {
                client,
                url,
                service,
                local: *addr.ip(),
                port,
            });
        }
    }
    Err("no gateway found".into())
}

impl Gateway {
    // A failed address lookup must not lose ownership of an installed mapping.
    async fn status(&self) -> Status {
        let address = self
            .soap("GetExternalIPAddress", "")
            .await
            .map_err(|(_, e)| e)
            .and_then(|xml| {
                external(&xml).ok_or_else(|| "Router returned no external IPv4 address.".into())
            });
        Status::mapped("upnp", self.port, 3600, address)
    }

    async fn soap(&self, action: &str, args: &str) -> Result<String, (u16, String)> {
        let service = &self.service;
        let xml = format!(
            r#"<?xml version="1.0"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:{action} xmlns:u="{service}">{args}</u:{action}></s:Body></s:Envelope>"#
        );
        let response = self
            .client
            .post(self.url.clone())
            .header("Content-Type", "text/xml; charset=utf-8")
            .header("SOAPAction", format!("\"{service}#{action}\""))
            .body(xml)
            .send()
            .await
            .map_err(|_| (0, format!("Router did not respond to {action}.")))?;
        let status = response.status();
        let xml = body(response).await.map_err(|e| (0, e))?;
        if let Some(err) = fault(&xml) {
            return Err(err);
        }
        if !status.is_success() || !xml.contains(&format!("{action}Response")) {
            return Err((0, format!("Router rejected {action} ({status}).")));
        }
        Ok(xml)
    }
    fn key(&self) -> String {
        format!("<NewRemoteHost></NewRemoteHost><NewExternalPort>{}</NewExternalPort><NewProtocol>TCP</NewProtocol>",self.port)
    }
    async fn add(&self) -> Result<(), String> {
        let args = |lease: u32| {
            format!("{}<NewInternalPort>{}</NewInternalPort><NewInternalClient>{}</NewInternalClient><NewEnabled>1</NewEnabled><NewPortMappingDescription>OSminiAI Remote Agent Feed</NewPortMappingDescription><NewLeaseDuration>{lease}</NewLeaseDuration>",self.key(),self.port,self.local)
        };
        let mut result = self.soap("AddPortMapping", &args(3600)).await;
        if matches!(result, Err((725, _))) {
            result = self.soap("AddPortMapping", &args(0)).await
        }
        result.map(|_| ()).map_err(|(_, e)| e)
    }
}

#[derive(Default, Clone)]
pub(super) struct Status {
    pub active: bool,
    pub ip: Option<Ipv4Addr>,
    pub error: Option<String>,

    pub method: Option<&'static str>,
    pub port: Option<u16>,
    renew: Duration,
}
impl Status {
    fn mapped(
        method: &'static str,
        port: u16,
        life: u32,
        address: Result<Ipv4Addr, String>,
    ) -> Self {
        let error = match &address {
            Err(e) => Some(e.clone()),
            Ok(ip) if ip.is_private() || ip.is_unspecified() || ip.is_link_local()
                || ip.is_loopback() || super::remote::is_tailscale(*ip) => {
                Some("Router has a private or shared WAN address. CGNAT or double NAT may prevent incoming connections.".into())
            }
            _ => None,
        };
        Self {
            active: true,
            method: Some(method),
            port: Some(port),
            ip: address.ok(),
            error,
            renew: Duration::from_millis(u64::from(life) * 500),
        }
    }
}
enum Router {
    Igd(Gateway),
    Udp(udp::Router),
}
impl Router {
    async fn map(&mut self) -> Result<Status, String> {
        match self {
            Self::Udp(router) => router.map().await,
            Self::Igd(router) => {
                router.add().await?;
                Ok(router.status().await)
            }
        }
    }
    async fn delete(self) {
        match self {
            Self::Udp(router) => router.delete().await,
            Self::Igd(router) => {
                let _ = router.soap("DeletePortMapping", &router.key()).await;
            }
        }
    }
}
async fn attempt(port: u16, gateway: Option<Gateway>) -> Result<(Router, Status), String> {
    let igd = timeout(Duration::from_secs(3), async {
        let router = match gateway {
            Some(g) => g,
            None => discover(port).await?,
        };
        router.add().await?;
        Ok::<_, String>(router)
    })
    .await
    .unwrap_or_else(|_| Err("request timed out".into()));
    let upnp = match igd {
        Ok(router) => {
            let status = router.status().await;
            return Ok((Router::Igd(router), status));
        }
        Err(e) => e,
    };
    let addr = timeout(Duration::from_millis(650), udp::gateway())
        .await
        .ok()
        .flatten();
    let try_udp = |pcp| async move {
        let mut router =
            Router::Udp(udp::Router::new(addr.ok_or("no default IPv4 gateway")?, port, pcp).await?);
        let status = router.map().await?;
        Ok::<_, String>((router, status))
    };
    let pcp = match try_udp(true).await {
        Ok(pair) => return Ok(pair),
        Err(e) => e,
    };
    try_udp(false).await.map_err(|e|format!("Auto port forward failed: UPnP: {upnp}; PCP: {pcp}; NAT-PMP: {e}. Your router may have these features disabled. You can forward the port manually or use Tailscale."))
}
pub(super) struct Mapping {
    pub status: watch::Receiver<Status>,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}
impl Mapping {
    pub fn start(port: u16) -> Self {
        Self::spawn(port, None)
    }

    fn spawn(port: u16, mut gateway: Option<Gateway>) -> Self {
        let (tx, status) = watch::channel(Status::default());
        let (stop, mut rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            loop {
                match attempt(port, gateway.take()).await {
                    Ok((mut router, mut state)) => {
                        loop {
                            let delay = state.renew;
                            let _ = tx.send(state);
                            tokio::select! {
                                _ = &mut rx => {
                                    router.delete().await;
                                    return;
                                }
                                _ = sleep(delay) => {}
                            }
                            match router.map().await {
                                Ok(next) => state = next,
                                Err(_) => break,
                            }
                        }
                        router.delete().await;
                        if rx.try_recv().is_ok() {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Status {
                            error: Some(error),
                            ..Status::default()
                        });
                        tokio::select! {
                            _ = &mut rx => return,
                            _ = sleep(Duration::from_secs(1800)) => {}
                        }
                    }
                }
            }
        });
        Self { status, stop, task }
    }
    pub async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

#[test]
fn control_urls() {
    let base = Url::parse("http://router/dev/info.xml").unwrap();
    for (prefix, path, expected) in [
        ("", "http://router/a", "http://router/a"),
        ("", "/b", "http://router/b"),
        ("", "c", "http://router/dev/c"),
        (
            "<URLBase>http://router:80/root/</URLBase>",
            "d",
            "http://router/root/d",
        ),
    ] {
        let xml=format!("{prefix}<service><serviceType>other</serviceType></service><service><serviceType>{PPP}1</serviceType><controlURL>{path}</controlURL></service>");
        assert_eq!(description(&xml, &base).unwrap().1.as_str(), expected);
    }
}
#[test]
fn ssdp_location() {
    assert_eq!(
        location("HTTP/1.1 200 OK\r\nlOcAtIoN: http://router/root.xml \r\n")
            .unwrap()
            .path(),
        "/root.xml"
    );
}
#[test]
fn soap_ip() {
    assert_eq!(
        external("<u:NewExternalIPAddress> 1.2.3.4 </u:NewExternalIPAddress>"),
        Some(Ipv4Addr::new(1, 2, 3, 4))
    );
}
#[test]
fn soap_fault() {
    assert_eq!(fault("<s:Fault><errorCode>725</errorCode><errorDescription>OnlyPermanentLeasesSupported</errorDescription></s:Fault>").unwrap(),(725,"UPnP error 725: OnlyPermanentLeasesSupported".into()));
}

#[tokio::test]
async fn permanent_lease_and_cleanup() {
    use axum::{http::StatusCode, routing::post, Router};
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = Gateway {
        client: Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(1))
            .build()
            .unwrap(),
        service: format!("{IP}1"),
        url: Url::parse(&format!("http://{}/", socket.local_addr().unwrap())).unwrap(),
        local: Ipv4Addr::LOCALHOST,
        port: 12345,
    };
    let (tx, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let app = Router::new().route("/", post(move |xml: String| async move {
        tx.send(xml.clone()).unwrap();
        if xml.contains("<NewLeaseDuration>3600") {
            return (StatusCode::INTERNAL_SERVER_ERROR, "<errorCode>725</errorCode>");
        }
        let response = if xml.contains("<u:GetExternalIPAddress") {
            "<GetExternalIPAddressResponse><NewExternalIPAddress>1.2.3.4</NewExternalIPAddress></GetExternalIPAddressResponse>"
        } else if xml.contains("DeletePortMapping") {
            "<DeletePortMappingResponse/>"
        } else {
            "<AddPortMappingResponse/>"
        };
        (StatusCode::OK, response)
    }));
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let mut mapping = Mapping::spawn(12345, Some(gateway));
    mapping.status.changed().await.unwrap();
    assert!(mapping.status.borrow().active);
    assert_eq!(mapping.status.borrow().ip, Some(Ipv4Addr::new(1, 2, 3, 4)));
    mapping.stop().await;
    for marker in [
        "<NewLeaseDuration>3600",
        "<NewLeaseDuration>0",
        "<u:GetExternalIPAddress",
        "<u:DeletePortMapping",
    ] {
        assert!(calls.try_recv().unwrap().contains(marker));
    }
    server.abort();
}
