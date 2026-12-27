use crate::{
    host::{self, Mode},
    native::{self, NativeResult},
    Kernel, OsMiniError as E, Result,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{collections::VecDeque, path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::oneshot,
};

#[cfg(unix)]
pub(crate) struct Tree(i32);
#[cfg(unix)]
impl Tree {
    pub(crate) fn spawn(cmd: &mut Command) -> Result<(Child, Self)> {
        let child = cmd.process_group(0).spawn()?;
        let tree = Self(child.id().unwrap() as i32);
        Ok((child, tree))
    }
}
#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
pub(crate) struct Tree(std::os::windows::io::OwnedHandle);
#[cfg(windows)]
impl Tree {
    pub(crate) fn spawn(cmd: &mut Command) -> Result<(Child, Self)> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::{JobObjects::*, Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED}};
        #[link(name = "ntdll")]
        extern "system" {
            fn NtResumeProcess(process: std::os::windows::io::RawHandle) -> i32;
        }
        // Assign before the process can create children. Closing the last handle kills the job.
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let tree = Self(OwnedHandle::from_raw_handle(h));
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32,
            ) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            let child = cmd
                .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
                .spawn()?;
            let handle = child.raw_handle().unwrap();
            if AssignProcessToJobObject(tree.0.as_raw_handle(), handle) == 0
                || NtResumeProcess(handle) < 0
            {
                return Err(E::Other("could not attach process to job".into()));
            }
            Ok((child, tree))
        }
    }
}

#[derive(Default)]
struct Log {
    bytes: VecDeque<u8>,
    truncated: bool,
}
type Buffer = Arc<Mutex<Log>>;
async fn pump(
    mut reader: impl AsyncReadExt + Unpin,
    log: Buffer,
    limit: usize,
    secrets: crate::secrets::Shared,
) {
    let mut pending = Vec::new();
    let mut buf = [0; 8192];
    while let Ok(n) = reader.read(&mut buf).await {
        pending.extend_from_slice(&buf[..n]);
        let clean = secrets.filter(&mut pending, n == 0);
        let mut l = log.lock();
        l.bytes.extend(clean);
        let excess = l.bytes.len().saturating_sub(limit);
        if excess > 0 {
            l.truncated = true;
            l.bytes.drain(..excess);
        }
        if n == 0 {
            break;
        }
    }
}
#[derive(Default)]
struct Output {
    stdout: Buffer,
    stderr: Buffer,
    status: Mutex<Option<i32>>,
}
impl Output {
    fn result(&self, program: &str, args: &[String]) -> NativeResult {
        let mut a = self.stdout.lock();
        let mut b = self.stderr.lock();
        NativeResult {
            program: program.into(),
            args: args.to_vec(),
            status: self.status.lock().unwrap_or(-1),
            timed_out: false,
            truncated: a.truncated || b.truncated,
            stdout: String::from_utf8_lossy(a.bytes.make_contiguous()).into_owned(),
            stderr: String::from_utf8_lossy(b.bytes.make_contiguous()).into_owned(),
        }
    }
}
struct Job {
    id: String,
    session: String,
    program: String,
    out: Arc<Output>,
    stop: Option<oneshot::Sender<()>>,
}
/// Background commands have no default timeout, so cap how many may run at once.
pub(crate) const MAX_BACKGROUND: usize = 32;
fn background_limit() -> E {
    E::Limit(format!(
        "{MAX_BACKGROUND} background processes already running; stop one with native_stop first"
    ))
}
#[derive(Default)]
pub(crate) struct Processes {
    jobs: Mutex<VecDeque<Job>>,
    shutdown: tokio::sync::watch::Sender<bool>,
}
impl Processes {
    fn check_background_slot(&self) -> Result<()> {
        let jobs = self.jobs.lock();
        let running = jobs.iter().filter(|j| j.out.status.lock().is_none()).count();
        if running >= MAX_BACKGROUND {
            return Err(background_limit());
        }
        Ok(())
    }
    pub fn stop_all(&self) {
        self.shutdown.send_replace(true);
        self.jobs.lock().clear()
    }
    pub fn control(
        &self,
        home: &std::path::Path,
        session: &str,
        op: &str,
        id: &str,
    ) -> Result<Value> {
        let policy = host::load(home)?;
        let mut jobs = self.jobs.lock();
        let mut mine = jobs.iter_mut().filter(|j| {
            j.session == session
                && (op == "native_stop"
                    || matches!(
                        policy.commands.get(&j.program),
                        Some(Mode::Allow | Mode::Ask)
                    ))
        });
        if op == "native_list" {
            return Ok(Value::Array(
                mine.map(|j| json!({"id":j.id,"program":j.program,"status":*j.out.status.lock()}))
                    .collect(),
            ));
        }
        let job = mine
            .find(|j| j.id == id)
            .ok_or_else(|| E::NotFound("process".into()))?;
        if op == "native_stop" {
            if let Some(stop) = job.stop.take() {
                let _ = stop.send(());
            }
            return Ok(json!({"id":id,"stop_requested":true}));
        }
        let result = job.out.result(&job.program, &[]);
        Ok(
            json!({"id":id,"status":*job.out.status.lock(),"stdout":result.stdout,"stderr":result.stderr,"truncated":result.truncated}),
        )
    }
}
pub(crate) fn executable(name: &str, real: bool) -> Result<PathBuf> {
    let path = if real {
        std::env::var_os("PATH").unwrap_or_default()
    } else if cfg!(windows) {
        let root = std::env::var("SystemRoot").unwrap_or_default();
        format!(r"{root}\System32;{root}\System32\WindowsPowerShell\v1.0").into()
    } else {
        "/usr/bin:/bin:/usr/local/bin".into()
    };
    for dir in std::env::split_paths(&path).filter(|p| p.is_absolute()) {
        let path = if cfg!(windows) {
            dir.join(format!("{name}.exe"))
        } else {
            dir.join(name)
        };
        if path.is_file() {
            native::check_executable(&path)?;
            return Ok(path);
        }
        #[cfg(windows)]
        if name == "npm" && dir.join("npm.cmd").is_file() {
            native::check_executable(&dir.join("npm.cmd"))?;
            return Ok(dir.join("npm.cmd"));
        }
    }
    Err(E::NotFound(format!(
        "command {name} (check host PATH settings)"
    )))
}
pub(crate) struct Request<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    pub stdin: Option<String>,
    pub cwd: Option<String>,
    pub timeout: Option<u64>,
    pub background: bool,
}

impl Kernel {
    pub(crate) async fn execute(&self, session: &str, r: Request<'_>) -> Result<Value> {
        let s = self.session(session)?;
        if !s.caps.allow_exec {
            return Err(E::Permission("allow_exec".into()));
        }
        let home = &self.config().home;
        let policy = host::load(home)?;
        let base = self.native_policy();
        let name = host::name(r.program)?;
        let Some(mode) = policy.commands.get(&name) else {
            // The legacy checker lowercases and strips .exe even on Unix.
            // Never let a spelling variant fall back through that path.
            if native::command_name(&name) != name && !base.allowlist.iter().any(|v| v == &name) {
                return Err(E::Policy("use the configured executable name".into()));
            }
            if r.background || r.stdin.is_some() || r.cwd.is_some() {
                return Err(E::Policy("configure command in host settings first".into()));
            }
            let mut legacy = base.clone();
            legacy.timeout_ms = policy.timeout_ms.unwrap_or(base.timeout_ms);
            let mut shutdown = self.processes().shutdown.subscribe();
            if *shutdown.borrow() {
                return Err(E::Cancelled);
            }
            let run =
                native::run_native(&legacy, s.vfs.workspace(), r.program, r.args, &[], r.timeout);
            // Dropping the run on shutdown kills the child (kill_on_drop).
            let mut result = tokio::select! {
                result = run => result?,
                _ = shutdown.changed() => return Err(E::Cancelled),
            };
            let store = crate::secrets::Store::load(home)?;
            result.stdout = store.text(&result.stdout);
            result.stderr = store.text(&result.stderr);
            return Ok(json!(result));
        };
        if *mode == Mode::Deny {
            return Err(E::Policy(format!("{name} denied")));
        }
        let mut cwd = s.vfs.workspace().canonicalize()?;
        let mut project = None;
        if let Some(path) = &r.cwd {
            let path = path.replace('\\', "/");
            let sub = path
                .strip_prefix("mounts/")
                .ok_or_else(|| E::Invalid("cwd must be mounts/alias[/subdir]".into()))?;
            let (alias, rel) = sub.split_once('/').unwrap_or((sub, ""));
            let p = policy.project(home, alias)?;
            cwd = host::checked(&p.root, &crate::vfs::sanitize_rel(rel)?)?;
            if !cwd.is_dir() {
                return Err(E::Invalid("cwd must be a directory".into()));
            }
            project = Some(p);
        }
        let ms = if r.background {
            native::background_timeout_ms(r.timeout)
        } else {
            native::foreground_timeout_ms(policy.timeout_ms.unwrap_or(base.timeout_ms), r.timeout)
        };
        let exe = executable(&name, policy.real_path)?;
        if r.background {
            self.processes().check_background_slot()?;
        }
        if *mode == Mode::Ask || project.is_some_and(|p| p.ask) {
            host::require(
                home,
                json!({"session":session,"program":name,"executable":exe,"args":r.args,"cwd":cwd,"stdin":r.stdin,"background":r.background,"timeout_ms":(ms != 0).then_some(ms),"inherit_env":policy.inherit_env,"real_path":policy.real_path}),
            )?;
        }
        if let Some(p) = project {
            crate::checkpoint::take(home, &p.root)?;
        }
        let mut cmd = Command::new(dunce::simplified(&exe));
        cmd.args(r.args)
            .current_dir(dunce::simplified(&cwd))
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !policy.inherit_env {
            cmd.env_clear();
            native::apply_safe_env(&mut cmd, &cwd);
        } else if !policy.real_path {
            native::safe_path(&mut cmd);
        }
        if policy.real_path {
            cmd.env("PATH", std::env::var_os("PATH").unwrap_or_default());
        }
        let secrets = Arc::new(crate::secrets::Store::load(home)?);
        cmd.envs(secrets.bindings("env", &name));
        cmd.env(native::AGENT_MARKER, "1");
        let mut shutdown = self.processes().shutdown.subscribe();
        if *shutdown.borrow() {
            return Err(E::Cancelled);
        }
        let (mut child, tree) = Tree::spawn(&mut cmd)?;
        let mut input = child.stdin.take().unwrap();
        let out = Arc::new(Output::default());
        let a = tokio::spawn(pump(
            child.stdout.take().unwrap(),
            out.stdout.clone(),
            base.stdout_limit,
            secrets.clone(),
        ));
        let b = tokio::spawn(pump(
            child.stderr.take().unwrap(),
            out.stderr.clone(),
            base.stderr_limit,
            secrets.clone(),
        ));
        let data = r.stdin.unwrap_or_default();
        tokio::spawn(async move {
            let _ = input.write_all(data.as_bytes()).await;
        });
        let (stop, rx) = oneshot::channel();
        let state = out.clone();
        let wait = async move {
            let status = tokio::select! {
            result=child.wait()=>result.map(|s|s.code().unwrap_or(-1)).map_err(E::from),
            _=rx=>Ok(-1),
            _=shutdown.changed()=>Err(E::Cancelled),
            _=tokio::time::sleep(Duration::from_millis(ms)),if ms!=0=>Err(E::Timeout(ms))
            };
            drop(tree);
            let _ = child.wait().await;
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                let _ = tokio::join!(a, b);
            })
            .await;
            *state.status.lock() = Some(*status.as_ref().unwrap_or(&124));
            status
        };
        if r.background {
            let mut jobs = self.processes().jobs.lock();
            if jobs.len() >= MAX_BACKGROUND {
                if let Some(i) = jobs.iter().position(|j| j.out.status.lock().is_some()) {
                    jobs.remove(i);
                } else {
                    return Err(background_limit());
                }
            }
            let id = uuid::Uuid::new_v4().to_string();
            jobs.push_back(Job {
                id: id.clone(),
                session: session.into(),
                program: name,
                out,
                stop: Some(stop),
            });
            tokio::spawn(wait);
            Ok(json!({"id":id}))
        } else {
            wait.await?;
            drop(stop);
            Ok(json!(out.result(&name, r.args)))
        }
    }
}

#[tokio::test]
async fn split_secret_never_enters_live_log() {
    use tokio::io::AsyncWriteExt;
    let home = tempfile::tempdir().unwrap();
    host::admin(
        home.path(),
        host::Action::Secret {
            name: "test".into(),
            kind: "env".into(),
            target: "fake".into(),
            key: "API_TOKEN".into(),
            value: "sensitive".into(),
        },
    )
    .unwrap();
    let store = Arc::new(crate::secrets::Store::load(home.path()).unwrap());
    assert_eq!(
        store.bindings("env", "fake").next(),
        Some(("API_TOKEN", "sensitive"))
    );
    assert!(store.bindings("env", "other").next().is_none());
    let (mut tx, rx) = tokio::io::duplex(1);
    let out = Output::default();
    let read = tokio::spawn(pump(rx, out.stdout.clone(), 100, store));
    tx.write_all(b"ok sensi").await.unwrap();
    assert_eq!(out.result("", &[]).stdout, "ok ");
    tx.write_all(b"tive!").await.unwrap();
    drop(tx);
    read.await.unwrap();
    assert_eq!(out.result("", &[]).stdout, "ok [REDACTED]!");
}
