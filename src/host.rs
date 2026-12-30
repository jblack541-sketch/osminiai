//! Human-only configuration. Agent calls can request, never issue, grants.
use crate::{mounts::MountTable, OsMiniError as E, Result};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Allow,
    Ask,
    Deny,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PhoneControl {
    Allow,
    Revoke,
}

#[derive(Debug, Serialize, Deserialize, Subcommand)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    /// Allow or revoke paired-phone approvals and agent management (off by default)
    PhoneControl { state: PhoneControl },
    /// Enable screenshots or input for ten minutes, or turn both off and revoke approvals
    Desktop { power: String },
    /// Permit a full executable path as a desktop input target
    DesktopAdd { path: PathBuf },
    /// Remove a custom desktop input target
    DesktopRemove { path: PathBuf },
    /// Enable or disable private-network MCP. Plain HTTP! Disable UPnP/PCP forwarding.
    RemoteMcp {
        #[arg(action = clap::ArgAction::Set)]
        enabled: bool,
    },
    /// Read a secret from stdin. Use env COMMAND VARIABLE, header ORIGIN HEADER or wake BOT url|auth.
    Secret {
        name: String,
        kind: String,
        target: String,
        key: String,
        #[arg(skip)]
        #[serde(default, skip_serializing)]
        value: String,
    },
    RemoveSecret {
        name: String,
    },
    /// Rotate the local dashboard host settings key
    #[serde(skip)]
    Key,
    /// Retain browser site data for one session
    KeepLogin { session: String },
    /// Delete retained browser data and disable retention
    ForgetLogins { session: String },
    /// Show instructions for signing in via the dashboard Host settings view
    SignIn {
        session: String,
        /// Optional page URL (http or https)
        #[arg(long)]
        #[serde(default)]
        url: Option<String>,
    },
    /// List policy, pending host approvals and checkpoints
    Show,
    /// Bind an existing folder as writable at mounts/ALIAS
    Bind {
        alias: String,
        path: PathBuf,
        #[arg(long)]
        #[serde(default)]
        ask: bool,
    },
    Unbind {
        alias: String,
    },
    /// Set one command mode. Allow runs arbitrary arguments as you.
    Set {
        program: String,
        mode: Mode,
    },
    /// Shells allow arbitrary commands as your OS user!
    Preset {
        preset: String,
    },
    /// Replace execution options for configured commands. The timeout applies to foreground
    /// commands only (default 600000 ms = 10 minutes; 0 disables). Background commands have none.
    Options {
        /// Foreground command timeout in ms. Omit to keep the current value.
        #[arg(long)]
        #[serde(default)]
        timeout_ms: Option<u64>,
        #[arg(long)]
        inherit_env: bool,
        #[arg(long)]
        real_path: bool,
    },
    /// Allow one identical retry or deny the request
    Decide {
        id: String,
        decision: Mode,
    },
    /// Restore a checkpoint and save displaced files to trash
    Undo {
        alias: String,
        id: String,
    },
}
#[derive(Debug, Serialize, Deserialize, Clone)]
pub(crate) struct Project {
    pub root: PathBuf,
    pub ask: bool,
}
#[derive(Debug, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Policy {
    pub remote_mcp: bool,
    pub phone_control: bool,
    pub keep_login: std::collections::BTreeSet<String>,
    pub projects: BTreeMap<String, Project>,
    pub commands: BTreeMap<String, Mode>,
    pub timeout_ms: Option<u64>,
    pub inherit_env: bool,
    pub real_path: bool,
}
static MUTATION: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub(crate) fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub(crate) fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    f.write_all(&serde_json::to_vec_pretty(value)?)?;
    f.persist(path).map_err(|e| e.error)?;
    Ok(())
}
pub(crate) fn load(home: &Path) -> Result<Policy> {
    match fs::read(home.join("host.json")) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Policy::default()),
        Err(e) => Err(e.into()),
    }
}
/// True only when the owner explicitly enabled phone approvals and agent management on this PC.
/// Fails closed (false) if host.json is absent, unreadable, or predates this grant.
pub(crate) fn phone_control_allowed(home: &Path) -> bool {
    load(home).map(|p| p.phone_control).unwrap_or(false)
}
/// Turns off phone_control when it was previously allowed (e.g. on phone token rotation).
pub(crate) fn revoke_phone_control(home: &Path) {
    let _guard = MUTATION.lock();
    if let Ok(mut p) = load(home) {
        if p.phone_control {
            p.phone_control = false;
            let _ = save(&home.join("host.json"), &p);
        }
    }
}
pub(crate) fn name(s: &str) -> Result<String> {
    if s.is_empty()
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        || s.starts_with('.')
        || s.ends_with('.')
    {
        return Err(E::Policy("use a bare command name".into()));
    }
    let mut n = s.to_string();
    if cfg!(windows) {
        n = n.to_ascii_lowercase();
        if n.ends_with(".exe") {
            n.truncate(n.len() - 4)
        }
    }
    Ok(n)
}
impl Project {
    pub fn check(&self, home: &Path) -> Result<()> {
        let h = home.canonicalize()?;
        if self.root.canonicalize()? != self.root
            || !self.root.is_dir()
            || h.starts_with(&self.root)
            || self.root.starts_with(h)
            || self.root.parent().is_none()
        {
            return Err(E::Policy(
                "project must be separate from OSminiAI home and retain its original path".into(),
            ));
        }
        Ok(())
    }
}
impl Policy {
    pub fn project(&self, home: &Path, alias: &str) -> Result<&Project> {
        let p = self
            .projects
            .get(alias)
            .ok_or_else(|| E::Permission(format!("read-only or unknown mount {alias}")))?;
        p.check(home)?;
        Ok(p)
    }
    pub fn mounts(&self, home: &Path, mut table: MountTable) -> Result<MountTable> {
        for (a, p) in &self.projects {
            if p.check(home).is_ok() {
                table.add(&p.root, a)?;
            }
        }
        Ok(table)
    }
}
fn fresh(p: &Path) -> bool {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|d| d.as_secs() < 300)
}
pub(crate) fn require(home: &Path, action: Value) -> Result<()> {
    let mut clean = action.clone();
    crate::secrets::Store::load(home)?.clean(&mut clean);
    if clean != action {
        return Err(E::Permission("secret in approval details".into()));
    }
    let dir = home.join("host-requests");
    fs::create_dir_all(&dir)?;
    let id = digest(&serde_json::to_vec(&action)?);
    let grant = dir.join(format!("{id}.allow"));
    if fresh(&grant)
        && fs::read(&grant)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .as_ref()
            == Some(&action)
        && fs::remove_file(grant).is_ok()
    {
        return Ok(());
    }
    let pending = dir.join(&id);
    if !fresh(&pending) {
        save(&pending, &action)?
    }
    Err(E::Permission(format!("host approval required ({id}). Review in Host settings or osminiai host show, then retry the identical request.")))
}
pub fn admin(home: &Path, action: Action) -> Result<Value> {
    fs::create_dir_all(home)?;
    // Revocation must not queue behind project checkpoints or policy loading.
    if matches!(&action, Action::Desktop { power } if power == "off") {
        return crate::desktop_control::configure(home, "off");
    }
    let _guard = MUTATION.lock();
    let mut p = load(home)?;
    let dir = home.join("host-requests");
    match action {
        Action::PhoneControl { state } => p.phone_control = state == PhoneControl::Allow,
        Action::DesktopAdd { path } => return crate::desktop_control::app(home, path, true),
        Action::DesktopRemove { path } => return crate::desktop_control::app(home, path, false),
        Action::Desktop { power } => return crate::desktop_control::configure(home, &power),
        Action::RemoteMcp { enabled } => p.remote_mcp = enabled,
        Action::Secret {
            name,
            kind,
            target,
            key,
            value,
        } => return crate::secrets::update(home, name, Some((kind, target, key, value))),
        Action::RemoveSecret { name } => return crate::secrets::update(home, name, None),
        Action::KeepLogin { session } => {
            if session.trim().is_empty() { return Err(E::Invalid("missing session".into())); }
            p.keep_login.insert(session);
        }
        Action::ForgetLogins { session } => {
            crate::adapters::profile::forget(home, &session)?;
            p.keep_login.remove(&session);
        }
        Action::SignIn { session, url } => {
            if std::env::var_os(crate::native::AGENT_MARKER).is_some() {
                return Err(E::Permission(
                    "Only the owner can sign in to a browser session.".into(),
                ));
            }
            if session.trim().is_empty() {
                return Err(E::Invalid("missing session".into()));
            }
            if let Some(raw_url) = url.as_deref() {
                crate::signin_stream::validate_http_url(raw_url)?;
            }
            let keep_enabled = p.keep_login.contains(&session);
            let message = if keep_enabled {
                format!(
                    "Browser sign-in runs in the OSminiAI dashboard using the bundled OSminiBrowser. Open the dashboard (osminiai ui), go to Host settings (/host), unlock with your host key, and click Sign in next to session '{session}'."
                )
            } else {
                format!(
                    "Keep logins is off for session '{session}'. First enable it with `osminiai host keep-login {session}` (or in Host settings), then open the dashboard (osminiai ui) -> Host settings (/host) -> Sign in."
                )
            };
            return Ok(json!({
                "ok": true,
                "session": session,
                "keep_login": keep_enabled,
                "dashboard_path": "/host",
                "message": message,
            }));
        }
        Action::Key => {
            let key = uuid::Uuid::new_v4().to_string();
            save(&home.join("host-key.json"), &digest(key.as_bytes()))?;
            return Ok(json!({"dashboard_key":key}));
        }
        Action::Show => {
            let mut requests = BTreeMap::new();
            if dir.exists() {
                for item in fs::read_dir(dir)? {
                    let path = item?.path();
                    if path.extension().is_none() && fresh(&path) {
                        requests.insert(
                            path.file_name().unwrap().to_string_lossy().into_owned(),
                            serde_json::from_slice::<Value>(&fs::read(path)?)?,
                        );
                    }
                }
            }
            return Ok(
                json!({"desktop":crate::desktop_control::show(home)?,"policy":p,"secrets":crate::secrets::Store::load(home)?.names(),"requests":crate::secrets::scrub(home,json!(requests)),"checkpoints":crate::checkpoint::list(home)?}),
            );
        }
        Action::Decide { id, decision } => {
            if id.starts_with("desktop-") { return crate::desktop_control::decide(home, &id, decision); }
            if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || decision == Mode::Ask
            {
                return Err(E::Invalid("expected request id and allow or deny".into()));
            }
            let path = dir.join(&id);
            if !fresh(&path)
                || digest(&serde_json::to_vec(&serde_json::from_slice::<Value>(
                    &fs::read(&path)?,
                )?)?)
                    != id
            {
                return Err(E::Invalid("expired request".into()));
            }
            if decision == Mode::Allow {
                fs::rename(path, dir.join(format!("{id}.allow")))?
            } else {
                fs::remove_file(path)?
            }
            return Ok(json!({"decision":decision}));
        }
        Action::Undo { alias, id } => {
            return crate::checkpoint::undo(home, &p.project(home, &alias)?.root, &id)
        }
        Action::Bind { alias, path, ask } => {
            let mut t = MountTable::load(
                home,
                &crate::adapters::discover::load_adapter_config(home).mounts_ro,
            )?;
            let m = t.add(&path, &alias)?;
            if path.canonicalize()?.to_str().is_none() {
                return Err(E::Invalid("project path must be UTF-8".into()));
            }
            let project = Project {
                root: m.host_path.into(),
                ask,
            };
            project.check(home)?;
            for existing in p.projects.values() {
                if project.root.starts_with(&existing.root)
                    || existing.root.starts_with(&project.root)
                {
                    return Err(E::Conflict("overlapping project".into()));
                }
            }
            if p.projects.insert(m.alias, project).is_some() {
                return Err(E::Conflict("alias already bound".into()));
            }
        }
        Action::Unbind { alias } => {
            p.projects.remove(&alias);
        }
        Action::Options {
            timeout_ms,
            inherit_env,
            real_path,
        } => {
            if timeout_ms.is_some() {
                p.timeout_ms = timeout_ms;
            }
            p.inherit_env = inherit_env;
            p.real_path = real_path;
        }
        Action::Set { program, mode } => {
            p.commands.insert(name(&program)?, mode);
        }
        Action::Preset { preset } => {
            let names = preset_commands(&preset, std::env::consts::OS)?;
            for n in names.split_whitespace() {
                p.commands.entry(n.into()).or_insert(Mode::Ask);
            }
        }
    }
    save(&home.join("host.json"), &p)?;
    Ok(json!(p))
}

pub(crate) fn checked(root: &Path, rel: &Path) -> Result<PathBuf> {
    let mut path = root.to_owned();
    if root.canonicalize()? != root {
        return Err(E::PathEscape(root.display().to_string()));
    }
    for part in rel.components() {
        let std::path::Component::Normal(s) = part else {
            return Err(E::PathEscape(rel.display().to_string()));
        };
        let text = s.to_string_lossy();
        if text.contains(':')
            || text.ends_with(['.', ' '])
            || text.eq_ignore_ascii_case(".git")
            || text.to_ascii_lowercase().starts_with("git~")
        {
            return Err(E::PathEscape(text.into_owned()));
        }
        path.push(s);
        match fs::symlink_metadata(&path) {
            Ok(m) => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if m.file_attributes() & 1024 != 0 {
                        return Err(E::PathEscape(path.display().to_string()));
                    }
                }
                if m.is_symlink() || path.canonicalize()? != path {
                    return Err(E::PathEscape(path.display().to_string()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}

pub(crate) fn edit(home: &Path, session: &str, path: &str, op: &str, data: &[u8]) -> Result<()> {
    let _guard = MUTATION.lock();
    let normalized = path.trim().replace('\\', "/");
    let mut parts = normalized.splitn(3, '/');
    if parts.next() != Some("mounts") {
        return Err(E::Invalid(path.into()));
    }
    let alias = parts.next().unwrap_or_default();
    let rel = crate::vfs::sanitize_rel(parts.next().unwrap_or_default())?;
    if rel.as_os_str().is_empty() {
        return Err(E::Permission("cannot modify mount root".into()));
    }
    let policy = load(home)?;
    let p = policy.project(home, alias)?;
    let dest = checked(&p.root, &rel)?;
    if p.ask {
        require(
            home,
            json!({"session":session,"op":op,"destination":dest,"bytes":data.len(),"preview":String::from_utf8_lossy(&data[..data.len().min(2048)]),"sha256":digest(data)}),
        )?;
    }
    let exists = dest.try_exists()?;
    if exists {
        crate::checkpoint::take(home, &p.root)?;
    }
    checked(&p.root, &rel)?;
    if op == "delete" {
        if dest.is_dir() {
            fs::remove_dir_all(dest)?
        } else {
            fs::remove_file(dest)?
        }
        return Ok(());
    }
    let parent = dest.parent().unwrap();
    fs::create_dir_all(parent)?;
    let mut f = tempfile::NamedTempFile::new_in(parent)?;
    if exists {
        let old = fs::metadata(&dest)?;
        if !old.is_file() {
            return Err(E::Invalid("expected regular file".into()));
        }
        if op == "append" {
            std::io::copy(&mut fs::File::open(&dest)?, &mut f)?;
        }
        f.as_file().set_permissions(old.permissions())?;
    }
    f.write_all(data)?;
    if exists {
        f.persist(dest)
    } else {
        f.persist_noclobber(dest)
    }
    .map_err(|e| e.error)?;
    Ok(())
}

fn preset_commands(preset: &str, os: &str) -> Result<&'static str> {
    match preset {
        "dev" => Ok("git cargo npm node python python3 pip uv"),
        "shells" if os == "windows" => Ok("cmd pwsh powershell"),
        "shells" => Ok("bash sh"),
        _ => Err(E::Invalid("choose dev or shells".into())),
    }
}

#[test]
fn platform_presets() {
    for os in ["linux", "windows", "macos"] {
        assert_eq!(preset_commands("dev", os).unwrap(), "git cargo npm node python python3 pip uv");
        let shells = if os == "windows" { "cmd pwsh powershell" } else { "bash sh" };
        assert_eq!(preset_commands("shells", os).unwrap(), shells);
        assert!(preset_commands("unknown", os).is_err());
    }
}

#[test]
fn phone_control_defaults_off_and_toggles_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    // Fresh home: off by default.
    assert!(!phone_control_allowed(home));
    // Older host.json without phone_control: still off by default.
    fs::write(home.join("host.json"), r#"{"remote_mcp":false}"#).unwrap();
    assert!(!phone_control_allowed(home));
    // Explicit owner grant turns it on; explicit revoke turns it back off.
    admin(home, Action::PhoneControl { state: PhoneControl::Allow }).unwrap();
    assert!(phone_control_allowed(home));
    admin(home, Action::PhoneControl { state: PhoneControl::Revoke }).unwrap();
    assert!(!phone_control_allowed(home));
    // Helper revocation clears an active grant and is a no-op when already off.
    admin(home, Action::PhoneControl { state: PhoneControl::Allow }).unwrap();
    assert!(phone_control_allowed(home));
    revoke_phone_control(home);
    assert!(!phone_control_allowed(home));
}
