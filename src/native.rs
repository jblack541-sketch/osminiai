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

pub async fn run_native(
    policy: &NativePolicy,
    workspace: &Path,
    program: &str,
    args: &[String],
    extra_env: &[(String, String)],
    timeout_ms: Option<u64>,
) -> Result<NativeResult> {
    check_policy(policy, program)?;
    let timeout_ms = timeout_ms.unwrap_or(policy.timeout_ms).max(1);
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .kill_on_drop(true);

    apply_safe_env(&mut cmd, workspace);
    for (k, v) in extra_env {
        if is_safe_env_key(k) {
            cmd.env(k, v);
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| OsMiniError::Other(format!("failed to spawn '{program}': {e}")))?;

    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");
    let stdout_limit = policy.stdout_limit;
    let stderr_limit = policy.stderr_limit;

    let stdout_task = tokio::spawn(async move { read_capped(&mut stdout, stdout_limit).await });
    let stderr_task = tokio::spawn(async move { read_capped(&mut stderr, stderr_limit).await });

    let wait = timeout(Duration::from_millis(timeout_ms), child.wait()).await;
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

fn apply_safe_env(cmd: &mut Command, workspace: &Path) {
    cmd.env("OSMINIAI_WORKSPACE", workspace);
    cmd.env("HOME", workspace);
    cmd.env("TMP", workspace);
    cmd.env("TEMP", workspace);
    cmd.env("LANG", "C");
    #[cfg(unix)]
    {
        cmd.env("PATH", "/usr/bin:/bin:/usr/local/bin");
        cmd.env("PWD", workspace);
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
    }
}
