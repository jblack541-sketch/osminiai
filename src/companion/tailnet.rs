use super::discovery::{now, user_dir};
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
};

#[derive(Default)]
pub(super) struct Helper {
    child: Option<Child>,
    port: u16,
}

fn binary(custom: Option<std::ffi::OsString>, exe: Option<PathBuf>) -> Option<PathBuf> {
    custom.map(PathBuf::from).or_else(|| {
        exe.map(|p| p.with_file_name(format!("osminiai-tailnet{}", std::env::consts::EXE_SUFFIX)))
    })
}
fn parse(bytes: &[u8], pid: u32) -> Option<Value> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    (v["pid"] == pid && now().abs_diff(v["updated"].as_u64()?) < 15).then_some(v)
}
impl Drop for Helper {
    fn drop(&mut self) {
        self.stop()
    }
}
impl Helper {
    fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    pub(super) fn update(&mut self, port: u16, action: &str) -> Value {
        let bin = binary(
            std::env::var_os("OSMINIAI_TAILNET_HELPER"),
            std::env::current_exe().ok(),
        );
        let found = bin.as_ref().is_some_and(|p| p.is_file());
        let mut out = json!({"enabled":false,"state":"stopped","ip4":"","auth_url":"","error":"","helper_found":found});
        let result = (|| -> std::io::Result<()> {
            let dir = user_dir()
                .ok_or_else(|| std::io::Error::other("Cannot find OSminiAI home"))?
                .join("tailnet");
            let flag = dir.join("enabled");
            out["enabled"] = json!(flag.exists());
            match action {
                "enable" => {
                    fs::create_dir_all(&dir)?;
                    fs::write(&flag, b"1")?;
                }
                "disable" if flag.exists() => fs::remove_file(&flag)?,
                _ => {}
            }
            let enabled = flag.exists();
            out["enabled"] = json!(enabled);
            if !enabled || port != self.port {
                self.stop()
            }
            if !enabled {
                return Ok(());
            }
            if !found {
                return Err(std::io::Error::other(
                    "Missing osminiai-tailnet helper beside OSminiAI",
                ));
            }
            if port == 0 {
                return Err(std::io::Error::other("Phone listener is off"));
            }
            let status = dir.join("status.json");
            if let Some(c) = self.child.as_mut() {
                if let Some(exit) = c.try_wait()? {
                    if action == "enable" {
                        self.stop()
                    } else {
                        return Err(std::io::Error::other(format!(
                            "Tailscale helper exited ({exit}). Disable and enable to retry."
                        )));
                    }
                }
            }
            if self.child.is_none() {
                let mut cmd = Command::new(bin.unwrap());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x08000000);
                }
                self.child = Some(
                    cmd.arg("--state")
                        .arg(dir.join("state"))
                        .arg("--status")
                        .arg(&status)
                        .arg("--forward")
                        .arg(format!("127.0.0.1:{port}"))
                        .arg("--listen-port")
                        .arg(port.to_string())
                        .arg("--parent-pid")
                        .arg(std::process::id().to_string())
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()?,
                );
                self.port = port;
            }
            out["state"] = json!("starting");
            if let Some(v) = fs::read(status)
                .ok()
                .and_then(|b| parse(&b, self.child.as_ref()?.id()))
            {
                for key in ["state", "error", "auth_url", "ip4"] {
                    out[key] = v[key].clone()
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            out["state"] = json!("error");
            out["error"] = json!(e.to_string())
        }
        out
    }
}
pub(super) fn append(ips: &mut Vec<std::net::IpAddr>, v: Value) {
    if v["state"] == "running" {
        if let Some(ip) = v["ip4"]
            .as_str()
            .and_then(|s| s.parse::<std::net::Ipv4Addr>().ok())
        {
            let addr = ip.into();
            if !ips.contains(&addr) {
                ips.push(addr)
            }
        }
    }
}
#[test]
fn status_and_invite() {
    let b =
        serde_json::to_vec(&json!({"pid":7,"updated":now(),"state":"running","ip4":"100.64.1.2"}))
            .unwrap();
    assert!(parse(&b, 8).is_none());
    let mut ips = vec![];
    for _ in 0..2 {
        append(&mut ips, parse(&b, 7).unwrap())
    }
    assert_eq!(ips.len(), 1);
    assert_eq!(ips[0].to_string(), "100.64.1.2");
}
#[test]
fn helper_path() {
    assert_eq!(
        binary(Some("custom".into()), None).unwrap(),
        PathBuf::from("custom")
    );
    assert!(binary(None, Some("dir/app".into()))
        .unwrap()
        .starts_with("dir"));
}
