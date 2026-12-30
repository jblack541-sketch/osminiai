use crate::config::NativePolicy;
use crate::error::{OsMiniError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeResult {
    pub program: String,
    pub args: Vec<String>,
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub truncated: bool,
}

pub fn command_name(program: &str) -> String {
    Path::new(program)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| program.to_string())
        .trim_end_matches(".exe")
        .trim_end_matches(".EXE")
        .to_ascii_lowercase()
}

pub const AGENT_MARKER: &str = "OSMINIAI_AGENT_COMMAND";

pub(crate) fn self_named(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    matches!(name.strip_suffix(".exe").unwrap_or(&name), "osminiai" | "osminiai-desktop")
}

pub(crate) fn check_executable(path: &Path) -> Result<()> {
    if self_named(path) || self_named(&path.canonicalize()?)
        || same_file::is_same_file(path, std::env::current_exe()?)?
    {
        return Err(OsMiniError::Policy("agent commands cannot launch OSminiAI".into()));
    }
    Ok(())
}

pub fn check_policy(policy: &NativePolicy, program: &str) -> Result<()> {
    if program.contains('\0') {
        return Err(OsMiniError::Invalid("program contains NUL".into()));
    }
    let name = command_name(program);
    if policy.denylist.iter().any(|d| command_name(d) == name) {
        return Err(OsMiniError::Policy(format!("command '{name}' is denied")));
    }
    if policy.allowlist.is_empty()
        || policy
            .allowlist
            .iter()
            .any(|a| a == "*" || command_name(a) == name)
    {
        Ok(())
    } else {
        Err(OsMiniError::Policy(format!(
            "command '{name}' is not on the allowlist"
        )))
    }
}

/// Effective limit for a foreground command, in ms (0 means no limit). `configured` is the
/// Host settings value (or the built-in default); a caller may shorten it but never extend it.
pub(crate) fn foreground_timeout_ms(configured: u64, requested: Option<u64>) -> u64 {
    match requested {
        Some(n) if n > 0 && (configured == 0 || n < configured) => n,
        _ => configured,
    }
}

/// Effective limit for a background command, in ms (0 means no limit). Background commands
/// ignore the foreground setting and run until they exit, are stopped, or OSminiAI shuts
/// down, unless the caller asked for a limit explicitly.
pub(crate) fn background_timeout_ms(requested: Option<u64>) -> u64 {
    requested.unwrap_or(0)
}

pub async fn run_native(
    policy: &NativePolicy,
    workspace: &Path,
    program: &str,
    args: &[String],
    extra_env: &[(String, String)],
    timeout_ms: Option<u64>,
) -> Result<NativeResult> {
    check_policy(policy, program)?;
    let timeout_ms = foreground_timeout_ms(policy.timeout_ms, timeout_ms);
    let exe = if Path::new(program).components().count() > 1 {
        let path = workspace.canonicalize()?.join(program);
        check_executable(&path)?;
        path
    } else {
        crate::processes::executable(&crate::host::name(program)?, false)?
    };
    let mut cmd = Command::new(dunce::simplified(&exe));
    cmd.args(args)
        .current_dir(dunce::simplified(workspace))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .kill_on_drop(true);

    apply_safe_env(&mut cmd, workspace);
    if exe
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("ollama"))
    {
        cmd.env("OLLAMA_FLASH_ATTENTION", "1")
            .env("OLLAMA_KV_CACHE_TYPE", "q8_0");
    }
    for (k, v) in extra_env {
        if is_safe_env_key(k) {
            cmd.env(k, v);
        }
    }

    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // no console window
    cmd.env(AGENT_MARKER, "1");
    let mut child = cmd
        .spawn()
        .map_err(|e| OsMiniError::Other(format!("failed to spawn '{program}': {e}")))?;

    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");
    let stdout_limit = policy.stdout_limit;
    let stderr_limit = policy.stderr_limit;

    let stdout_task = tokio::spawn(async move { read_capped(&mut stdout, stdout_limit).await });
    let stderr_task = tokio::spawn(async move { read_capped(&mut stderr, stderr_limit).await });

    let wait = if timeout_ms == 0 {
        Ok(child.wait().await)
    } else {
        timeout(Duration::from_millis(timeout_ms), child.wait()).await
    };
    let (status, timed_out) = match wait {
        Ok(Ok(status)) => (status.code().unwrap_or(1), false),
        Ok(Err(e)) => return Err(e.into()),
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            (124, true)
        }
    };

    let (stdout_bytes, stdout_trunc) = stdout_task.await.unwrap_or((Vec::new(), false));
    let (stderr_bytes, stderr_trunc) = stderr_task.await.unwrap_or((Vec::new(), false));

    if timed_out {
        return Err(OsMiniError::Timeout(timeout_ms));
    }

    Ok(NativeResult {
        program: program.to_string(),
        args: args.to_vec(),
        status,
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out,
        truncated: stdout_trunc || stderr_trunc,
    })
}

async fn read_capped<R: AsyncReadExt + Unpin>(reader: &mut R, limit: usize) -> (Vec<u8>, bool) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut tmp).await {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < limit {
                    let take = (limit - buf.len()).min(n);
                    buf.extend_from_slice(&tmp[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    (buf, truncated)
}

pub(crate) fn apply_safe_env(cmd: &mut Command, workspace: &Path) {
    let workspace = dunce::simplified(workspace);
    cmd.env("OSMINIAI_WORKSPACE", workspace);
    cmd.env("HOME", workspace);
    cmd.env("TMP", workspace);
    cmd.env("TEMP", workspace);
    cmd.env("LANG", "C");
    #[cfg(unix)]
    cmd.env("PWD", workspace);
    safe_path(cmd);
}

pub(crate) fn safe_path(cmd: &mut Command) {
    #[cfg(unix)]
    {
        cmd.env("PATH", "/usr/bin:/bin:/usr/local/bin");
    }
    #[cfg(windows)]
    {
        if let Ok(root) = std::env::var("SystemRoot") {
            cmd.env("SystemRoot", &root);
            cmd.env("windir", &root);
            cmd.env(
                "PATH",
                format!("{root}\\System32;{root}\\System32\\WindowsPowerShell\\v1.0"),
            );
        } else {
            cmd.env("PATH", "C:\\Windows\\System32");
        }
        cmd.env("PATHEXT", ".COM;.EXE;.BAT;.CMD");
        if let Ok(comspec) = std::env::var("ComSpec") {
            cmd.env("ComSpec", comspec);
        }
    }
}

fn is_safe_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    !matches!(
        upper.as_str(),
        "LD_PRELOAD" | "LD_LIBRARY_PATH" | "DYLD_INSERT_LIBRARIES" | "PATH" | "PATHEXT"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::NativePolicy;
    use tempfile::tempdir;

    #[cfg(windows)]
    #[test]
    fn workspace_env_uses_plain_drive_paths() {
        let mut cmd = Command::new("cmd.exe");
        apply_safe_env(&mut cmd, Path::new(r"\\?\C:\project dir"));
        for key in ["HOME", "TMP", "TEMP", "OSMINIAI_WORKSPACE"] {
            let (_, value) = cmd.as_std().get_envs().find(|(k, _)| *k == key).unwrap();
            assert_eq!(value.unwrap(), r"C:\project dir");
        }
    }

    #[test]
    fn refuses_self_and_aliases() {
        for name in ["osminiai", "OSMINIAI-desktop.ExE", "OSminiAI.exe"] {
            assert!(check_executable(Path::new(name)).is_err());
        }
        let dir = tempdir().unwrap();
        let app = dir.path().join("editor.exe");
        std::fs::write(&app, []).unwrap();
        check_executable(&app).unwrap();
        assert!(check_executable(&std::env::current_exe().unwrap()).is_err());
        #[cfg(unix)] {
            let alias = dir.path().join("alias");
            std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &alias).unwrap();
            assert!(check_executable(&alias).is_err());
        }
    }

    #[tokio::test]
    async fn allowed_command_succeeds() {
        let dir = tempdir().unwrap();
        let policy = NativePolicy::default();
        let result = run_native(&policy, dir.path(), "hostname", &[], &[], Some(3000))
            .await
            .unwrap();
        assert_eq!(result.status, 0);
        assert!(!result.stdout.trim().is_empty());
    }

    #[tokio::test]
    async fn disallowed_command_is_blocked() {
        let dir = tempdir().unwrap();
        let policy = NativePolicy::default();
        let err = run_native(
            &policy,
            dir.path(),
            "python",
            &["-c".into(), "print(1)".into()],
            &[],
            Some(1000),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, OsMiniError::Policy(_)));
        let err = run_native(
            &policy,
            dir.path(),
            "rm",
            &["-rf".into(), "/".into()],
            &[],
            Some(1000),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, OsMiniError::Policy(_)));
    }

    #[tokio::test]
    async fn timeout_is_enforced() {
        let dir = tempdir().unwrap();
        let policy = NativePolicy {
            timeout_ms: 200,
            ..NativePolicy::default()
        };
        #[cfg(unix)]
        let (program, args) = ("sleep", vec!["5".to_string()]);
        #[cfg(windows)]
        let (program, args) = ("ping", vec!["-n".into(), "8".into(), "127.0.0.1".into()]);
        let err = run_native(&policy, dir.path(), program, &args, &[], Some(200))
            .await
            .unwrap_err();
        assert!(matches!(err, OsMiniError::Timeout(_)));
        // A caller cannot extend the configured limit.
        let err = run_native(&policy, dir.path(), program, &args, &[], Some(60_000))
            .await
            .unwrap_err();
        assert!(matches!(err, OsMiniError::Timeout(200)), "{err}");
    }

    #[tokio::test]
    async fn zero_configured_timeout_disables_the_limit() {
        let dir = tempdir().unwrap();
        let policy = NativePolicy {
            timeout_ms: 0,
            ..NativePolicy::default()
        };
        let result = run_native(&policy, dir.path(), "hostname", &[], &[], None)
            .await
            .unwrap();
        assert_eq!(result.status, 0);
    }

    #[test]
    fn timeout_resolution() {
        assert_eq!(NativePolicy::default().timeout_ms, 600_000);
        assert_eq!(foreground_timeout_ms(600_000, None), 600_000);
        assert_eq!(foreground_timeout_ms(600_000, Some(0)), 600_000);
        assert_eq!(foreground_timeout_ms(600_000, Some(1_000)), 1_000);
        assert_eq!(foreground_timeout_ms(600_000, Some(900_000)), 600_000);
        assert_eq!(foreground_timeout_ms(0, None), 0);
        assert_eq!(foreground_timeout_ms(0, Some(1_000)), 1_000);
        assert_eq!(background_timeout_ms(None), 0);
        assert_eq!(background_timeout_ms(Some(0)), 0);
        assert_eq!(background_timeout_ms(Some(1_000)), 1_000);
    }
}
