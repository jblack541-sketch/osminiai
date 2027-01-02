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

pub(super) fn user_dir() -> Option<PathBuf> {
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
        Self::publish_to(addr, workspace, user_dir())
    }

    fn publish_to(addr: SocketAddr, workspace: &Path, user: Option<PathBuf>) -> Self {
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
            "updated_at": now(),
            // Lets `osminiai host` edit the settings of the app that is actually running.
            "home": std::path::absolute(workspace)
                .ok()
                .and_then(|p| p.to_str().map(String::from)),
        })
        .to_string();
        let mut paths = vec![];
        for dir in user.into_iter().chain([workspace.to_owned()]) {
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

pub(super) fn local_url(url: &str) -> Option<reqwest::Url> {
    reqwest::Url::parse(url).ok().filter(|u| {
        u.scheme() == "http" && matches!(u.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
    })
}

/// Home folder of the desktop app or dashboard that is running now, from the user-level
/// discovery file. Only a live record is trusted: a loopback URL (as the companion CLI
/// requires), a running process with the recorded pid, a port that accepts connections and
/// an absolute, existing home folder. Records left behind by a crash are ignored.
pub fn running_app_home() -> Option<PathBuf> {
    running_app_home_in(&user_dir()?)
}

pub(crate) fn running_app_home_in(user_dir: &Path) -> Option<PathBuf> {
    live_record(user_dir).map(|(home, _)| home)
}

/// Only forward work to a live dashboard for this workspace.
pub fn running_app_url_for_home(home: &Path) -> Option<String> {
    app_url_in(home, user_dir())
}

fn app_url_in(home: &Path, user: Option<PathBuf>) -> Option<String> {
    let normalize = |p: &Path| p.canonicalize().or_else(|_| std::path::absolute(p)).ok();
    let target = normalize(home)?;
    std::iter::once(home.to_owned())
        .chain(user)
        .find_map(|dir| {
            let (recorded, url) = live_record(&dir)?;
            (normalize(&recorded)? == target).then_some(url)
        })
}

fn live_record(dir: &Path) -> Option<(PathBuf, String)> {
    let v = read(&dir.join("desktop.json"))?;
    let url = local_url(v["url"].as_str()?)?;
    let pid = u32::try_from(v["pid"].as_u64()?).ok()?;
    let home = PathBuf::from(v["home"].as_str().filter(|s| !s.is_empty())?);
    if !home.is_absolute() || !home.is_dir() || !crate::adapters::profile::pid_is_alive(pid) {
        return None;
    }
    let port = url.port()?;
    let ip: IpAddr = if url.host_str() == Some("[::1]") {
        Ipv6Addr::LOCALHOST.into()
    } else {
        [127, 0, 0, 1].into()
    };
    std::net::TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_millis(500))
        .ok()?;
    Some((home, url.origin().ascii_serialization()))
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
                if local_url(url).is_some() {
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
    let body = crate::secrets::scrub(&home, body);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn record(dir: &Path, url: &str, pid: u32, home: &Path) {
        fs::create_dir_all(dir).unwrap();
        let data = json!({"url": url, "port": 1, "pid": pid, "home": home});
        fs::write(dir.join("desktop.json"), data.to_string()).unwrap();
    }

    #[test]
    fn publish_advertises_absolute_home_and_live_record_is_trusted() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user");
        let home = temp.path().join("app").join(".osminiai");
        fs::create_dir_all(&home).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let discovery = Discovery::publish_to(addr, &home, Some(user.clone()));
        let v = read(&user.join("desktop.json")).unwrap();
        assert_eq!(v["home"], json!(home));
        assert_eq!(running_app_home_in(&user), Some(home.clone()));
        assert_eq!(
            app_url_in(&home.join("."), None),
            Some(format!("http://{addr}"))
        );
        assert_eq!(app_url_in(&user, None), None);
        fs::write(home.join("desktop.json"), "stale").unwrap();
        assert_eq!(
            app_url_in(&home, Some(user.clone())),
            Some(format!("http://{addr}"))
        );
        drop(discovery);
        assert!(!user.join("desktop.json").exists());
        assert_eq!(running_app_home_in(&user), None);
    }

    #[test]
    fn stale_or_invalid_records_are_ignored() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user");
        let home = temp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let live = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let me = process::id();
        record(&user, &live, me, &home);
        assert_eq!(running_app_home_in(&user), Some(home.clone()));
        // Process that has exited.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let dead = child.id();
        child.wait().unwrap();
        record(&user, &live, dead, &home);
        assert_eq!(running_app_home_in(&user), None);
        // Not listening any more.
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://127.0.0.1:{}", l.local_addr().unwrap().port())
        };
        record(&user, &closed, me, &home);
        assert_eq!(running_app_home_in(&user), None);
        // Off-machine URL, relative or missing home, older record without a home.
        record(&user, &live.replace("127.0.0.1", "192.0.2.1"), me, &home);
        assert_eq!(running_app_home_in(&user), None);
        record(&user, &live, me, Path::new("relative/.osminiai"));
        assert_eq!(running_app_home_in(&user), None);
        record(&user, &live, me, &temp.path().join("missing"));
        assert_eq!(running_app_home_in(&user), None);
        let old = json!({"url": live, "port": 1, "pid": me});
        fs::write(user.join("desktop.json"), old.to_string()).unwrap();
        assert_eq!(running_app_home_in(&user), None);
        fs::write(user.join("desktop.json"), "not json").unwrap();
        assert_eq!(running_app_home_in(&user), None);
        drop(listener);
    }
}
