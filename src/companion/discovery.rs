use crate::error::{OsMiniError, Result};
use serde_json::{json, Value};
use std::{
    env, fs,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    process,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn user_dir() -> Option<PathBuf> {
    let var = |key: &str| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("OSMINIAI_USER_DIR").or_else(|| {
        #[cfg(windows)]
        let home = var("USERPROFILE").or_else(|| var("HOME"));
        #[cfg(not(windows))]
        let home = var("HOME");
        home.map(|p| p.join(".osminiai"))
    })
}
fn read(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_atomic(dir: &Path, path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".desktop-{}.tmp", process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = file.write_all(data);
    drop(file);
    result
        .and_then(|_| fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
}

pub(crate) struct Discovery(Vec<PathBuf>);
impl Discovery {
    pub(crate) fn publish(addr: SocketAddr, workspace: &Path) -> Self {
        let host = if addr.ip() == IpAddr::V6(Ipv6Addr::LOCALHOST) {
            "[::1]"
        } else {
            "127.0.0.1"
        };
        let port = addr.port();
        let data = json!({
            "url": format!("http://{host}:{port}"),
            "port": port,
            "pid": process::id(),
            "version": env!("CARGO_PKG_VERSION"),
            "updated_at": now()
        })
        .to_string();
        let mut paths = vec![];
        for dir in user_dir().into_iter().chain([workspace.to_owned()]) {
            let path = dir.join("desktop.json");
            if paths.contains(&path) {
                continue;
            }
            if write_atomic(&dir, &path, data.as_bytes()).is_ok() {
                paths.push(path);
            }
        }
        Self(paths)
    }
}
impl Drop for Discovery {
    fn drop(&mut self) {
        for path in &self.0 {
            if read(path).is_some_and(|v| v["pid"] == process::id()) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

pub fn resolve_token(explicit: Option<String>) -> Option<String> {
    explicit
        .or_else(|| env::var("OSMINIAI_TOKEN").ok())
        .filter(|s| !s.trim().is_empty())
}

pub fn resolve(explicit: Option<String>, home: PathBuf) -> Result<(String, Option<PathBuf>)> {
    if let Some(url) = explicit.or_else(|| {
        ["OSMINIAI_COMPANION_URL", "OSMINIAI_URL"]
            .into_iter()
            .find_map(|key| env::var(key).ok().filter(|s| !s.trim().is_empty()))
    }) {
        return Ok((url, None));
    }
    discover(home)
}

pub fn discover(home: PathBuf) -> Result<(String, Option<PathBuf>)> {
    for dir in [home, PathBuf::from(".osminiai")]
        .into_iter()
        .chain(user_dir())
    {
        let path = dir.join("desktop.json");
        if let Some(v) = read(&path) {
            if let Some(url) = v["url"].as_str() {
                // A workspace file must not redirect local status messages off-machine.
                if reqwest::Url::parse(url).is_ok_and(|u| {
                    u.scheme() == "http"
                        && matches!(u.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
                }) {
                    return Ok((url.into(), Some(path)));
                }
            }
        }
    }
    Err(OsMiniError::Message("OSminiAI desktop is not running (no valid desktop.json found, start OSminiAI-Desktop or osminiai serve)".into()))
}

pub async fn request(
    url: Option<String>,
    home: PathBuf,
    method: reqwest::Method,
    body: Value,
) -> Result<Value> {
    request_with_token(url, home, method, body, None).await
}

pub async fn request_with_token(
    url: Option<String>,
    home: PathBuf,
    method: reqwest::Method,
    body: Value,
    token: Option<String>,
) -> Result<Value> {
    let (url, file) = resolve(url, home)?;
    tokio::task::spawn_blocking(move || -> Result<Value> {
        let base = url.trim_end_matches('/');
        let get = method == reqwest::Method::GET;
        let suffix = if get { "" } else { "/status" };
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()?;
        let mut req = client.request(method, format!("{base}/api/companion{suffix}"));
        if let Some(token) = resolve_token(token) {
            req = req.bearer_auth(token);
        }
        if !get {
            req = req.json(&body);
        }
        let response = req.send().map_err(|err| {
            let hint = file.map(|p| format!(" (possibly stale discovery file {})", p.display()))
                .unwrap_or_default();
            let cause = std::error::Error::source(&err).unwrap_or(&err);
            OsMiniError::Message(format!(
                "Cannot reach OSminiAI desktop at {base}{hint}: {cause}. Start OSminiAI-Desktop or osminiai serve"
            ))
        })?;
        let status = response.status();
        let mut value: Value = response.json()?;
        if !status.is_success() || !value.is_object() {
            return Err(OsMiniError::Message(format!("{status}: {value}")));
        }
        value["url"] = json!(base);
        Ok(value)
    })
    .await
    .map_err(|e| OsMiniError::Other(e.to_string()))?
}
