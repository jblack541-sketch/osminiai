use crate::{companion::team, OsMiniError as E, Result};
use serde_json::{json, Value};
use std::{env, fs, path::Path};
#[cfg(any(target_os = "linux", test))]
use std::path::PathBuf;

#[cfg(windows)]
fn hidden_powershell() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}
#[cfg(not(windows))]
fn hidden_powershell() -> std::process::Command {
    std::process::Command::new("powershell.exe")
}

fn user_path(mode: &str) -> Result<String> {
    let exe = env::current_exe()?;
    let output = hidden_powershell()
        .env("OSM_DIR", exe.parent().unwrap())
        .env("OSM_MODE", mode)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            include_str!("path.ps1"),
        ])
        .output()?;
    if !output.status.success() {
        return Err(E::msg(String::from_utf8_lossy(&output.stderr).to_string()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
fn runtime(dir: &Path) -> bool {
    team::voice::runtime_library_path(dir).is_some()
}
pub(super) async fn checks(home: &Path, report: &mut Value) {
    let path = env::split_paths(&env::var_os("PATH").unwrap_or_default()).any(|p| {
        p.join(format!("osminiai{}", env::consts::EXE_SUFFIX))
            .is_file()
    });
    let writable = fs::create_dir_all(home)
        .and_then(|_| {
            let p = home.join(uuid::Uuid::new_v4().to_string());
            fs::File::create_new(&p)?;
            fs::remove_file(p)
        })
        .is_ok();
    let mut checks = vec![];
    let mut ok = true;
    let mut add = |name: &str, passed: bool, required: bool, fix: &str| {
        ok &= passed || !required;
        checks.push(json!({"name":name,"ok":passed,"detail":format!("{} check {}",if required{"Required"}else{"Optional"},if passed{"passed"}else{"failed"}),"fix":if passed{""}else{fix}}));
    };
    add(
        "path",
        path || env::current_exe().is_ok_and(|p| p.is_file()),
        true,
        "Add the OSminiAI executable directory to PATH",
    );
    if cfg!(windows) {
        add(
            "user_path",
            user_path("check").is_ok_and(|v| v == "already_present"),
            false,
            "Run osminiai setup --yes",
        );
    }
    add("home", writable, true, "Choose a writable OSMINIAI_HOME");
    add(
        "team",
        team::reachable(home).await,
        false,
        "Start the remote feed and run osminiai team join --code-stdin",
    );
    add(
        "voice",
        runtime(&home.join("models/kokoro")),
        false,
        if team::voice::auto_runtime_supported() {
            "Run osminiai setup --voice"
        } else {
            "Run osminiai setup --voice or set OSMINIAI_ORT_DYLIB on Unix"
        },
    );
    let missing = env::var("OSMINIAI_DOCTOR_SIMULATE_NO_VCREDIST").as_deref() == Ok("1");
    if cfg!(windows) || missing {
        let system = std::path::PathBuf::from(env::var_os("SystemRoot").unwrap_or_default())
            .join("System32");
        add("vc_runtime",!missing && ["vcruntime140.dll","msvcp140.dll"].iter().all(|n|system.join(n).is_file()),true,"Install the Microsoft Visual C++ Redistributable (x64): https://aka.ms/vs/17/release/vc_redist.x64.exe");
    }
    report["checks"] = json!(checks);
    report["ok"] = json!(ok);
}

pub(super) async fn run(
    home: &Path,
    shortcut: bool,
    autostart: bool,
    voice: bool,
    machine: bool,
    uninstall: bool,
) -> Result<()> {
    fs::create_dir_all(home)?;
    let mut result = json!({"ok":true,"home":home});
    if cfg!(windows) {
        result["path"] = json!(user_path(if uninstall { "remove" } else { "install" })?);
    }
    #[cfg(target_os = "linux")]
    if shortcut || autostart || uninstall {
        let exe = env::current_exe()?;
        let target_exe = crate::desktop::desktop_exe_beside(&exe).unwrap_or(exe);
        let abs_home = std::path::absolute(home)?;
        let user_home = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(env::home_dir)
            .ok_or_else(|| E::msg("Could not determine user home directory"))?;
        let xdg_data_home = env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let xdg_config_home = env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let dirs = LinuxDesktopDirs::from_env(
            &user_home,
            xdg_data_home.as_deref(),
            xdg_config_home.as_deref(),
        );
        apply_linux_desktop_entries(
            &dirs,
            &target_exe,
            &abs_home,
            shortcut,
            autostart,
            uninstall,
            &mut result,
        )?;
    }
    #[cfg(not(target_os = "linux"))]
    for (key, requested, folder) in [
        ("shortcut", shortcut, "DesktopDirectory"),
        ("start_menu", shortcut, "Programs"),
        ("autostart", autostart, "Startup"),
    ] {
        if !requested && !uninstall {
            continue;
        }
        if !cfg!(windows) {
            result[key] = json!("skipped");
            continue;
        }
        let exe = env::current_exe()?;
        let desktop = exe.with_file_name("OSminiAI-Desktop.exe");
        let script = r#"
            $ErrorActionPreference='Stop'
            $p=Join-Path ([Environment]::GetFolderPath($env:OSM_FOLDER)) 'OSminiAI.lnk'
            $s=(New-Object -ComObject WScript.Shell).CreateShortcut($p)
            if ($env:OSM_REMOVE -eq 'true') {
                if ((Test-Path -LiteralPath $p) -and ([IO.Path]::GetDirectoryName($s.TargetPath) -eq [IO.Path]::GetDirectoryName($env:OSM_TARGET))) {
                    Remove-Item -LiteralPath $p -Force
                }
                return
            }
            if ($env:OSM_FOLDER -eq 'Startup') { $s.WindowStyle=7 }
            $s.TargetPath=$env:OSM_TARGET
            $s.Arguments='--home "'+$env:OSM_HOME+'"'
            $s.Save()
        "#;
        let status = hidden_powershell()
            .env("OSM_TARGET", if desktop.is_file() { desktop } else { exe })
            .env("OSM_FOLDER", folder)
            .env("OSM_REMOVE", uninstall.to_string())
            .env("OSM_HOME", std::path::absolute(home)?)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                script,
            ])
            .status()?;
        if !status.success() {
            return Err(E::msg(format!("Could not set {key}")));
        }
        result[key] = json!(if uninstall { "removed" } else { "installed" });
    }
    if voice {
        let dir = home.join("models/kokoro");
        if team::voice::auto_runtime_supported() || runtime(&dir) {
            tokio::task::spawn_blocking(move || team::voice::setup(&dir))
                .await
                .map_err(|_| E::msg("Voice setup failed"))??;
            result["voice"] = json!("installed");
        } else {
            result["voice"] = json!("skipped")
        }
    }
    if machine {
        println!("{result}")
    } else {
        println!("Setup complete {result}")
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
struct LinuxDesktopDirs {
    applications: PathBuf,
    desktop: PathBuf,
    autostart: PathBuf,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxDesktopDirs {
    fn from_env(
        user_home: &Path,
        xdg_data_home: Option<&Path>,
        xdg_config_home: Option<&Path>,
    ) -> Self {
        let data_home = xdg_data_home
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| user_home.join(".local").join("share"));
        let config_home = xdg_config_home
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| user_home.join(".config"));
        Self {
            applications: data_home.join("applications"),
            desktop: user_home.join("Desktop"),
            autostart: config_home.join("autostart"),
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn desktop_exec_arg(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let needs_quote = raw.is_empty()
        || raw.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '\\' | '`' | '$' | '>' | '<' | '~' | '|' | '&' | ';' | '*' | '?'
                        | '#' | '(' | ')'
                )
        });
    let mut escaped = String::with_capacity(raw.len() + 2);
    if needs_quote {
        escaped.push('"');
    }
    for ch in raw.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            '%' => escaped.push_str("%%"),
            _ => escaped.push(ch),
        }
    }
    if needs_quote {
        escaped.push('"');
    }
    escaped
}

#[cfg(any(target_os = "linux", test))]
fn desktop_entry_content(exe: &Path, home: &Path, autostart: bool) -> String {
    let exec = format!("{} --home {}", desktop_exec_arg(exe), desktop_exec_arg(home));
    let mut content = format!(
        "[Desktop Entry]\nType=Application\nVersion=1.0\nName=OSminiAI\nComment=Lightweight local workstation for AI agents\nExec={exec}\nTerminal=false\nCategories=Development;Utility;\n"
    );
    if autostart {
        content.push_str("X-GNOME-Autostart-enabled=true\n");
    }
    content
}

#[cfg(any(target_os = "linux", test))]
fn write_desktop_file(path: &Path, content: &str, executable: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    let _ = executable;
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn remove_if_present(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

#[cfg(any(target_os = "linux", test))]
fn apply_linux_desktop_entries(
    dirs: &LinuxDesktopDirs,
    exe: &Path,
    osminiai_home: &Path,
    shortcut: bool,
    autostart: bool,
    uninstall: bool,
    result: &mut Value,
) -> Result<()> {
    let app_file = dirs.applications.join("osminiai.desktop");
    let desktop_file = dirs.desktop.join("osminiai.desktop");
    let autostart_file = dirs.autostart.join("osminiai.desktop");

    if uninstall {
        let mut removed_paths = Vec::new();
        for path in [&app_file, &desktop_file, &autostart_file] {
            if remove_if_present(path)? {
                removed_paths.push(path.to_path_buf());
            }
        }
        result["start_menu"] = json!("removed");
        result["shortcut"] = json!("removed");
        result["autostart"] = json!("removed");
        result["removed_paths"] = json!(removed_paths);
        return Ok(());
    }

    let mut created_paths = Vec::new();
    if shortcut {
        let content = desktop_entry_content(exe, osminiai_home, false);
        write_desktop_file(&app_file, &content, false)?;
        result["start_menu"] = json!("installed");
        result["start_menu_path"] = json!(&app_file);
        created_paths.push(app_file);

        if dirs.desktop.is_dir() {
            write_desktop_file(&desktop_file, &content, true)?;
            result["shortcut"] = json!("installed");
            result["shortcut_path"] = json!(&desktop_file);
            created_paths.push(desktop_file);
        } else {
            result["shortcut"] = json!("skipped");
        }
    }
    if autostart {
        let content = desktop_entry_content(exe, osminiai_home, true);
        write_desktop_file(&autostart_file, &content, false)?;
        result["autostart"] = json!("installed");
        result["autostart_path"] = json!(&autostart_file);
        created_paths.push(autostart_file);
    }
    if !created_paths.is_empty() {
        result["paths"] = json!(created_paths);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_desktop_entries_create_and_uninstall_with_default_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let user_home = tmp.path().join("home");
        fs::create_dir_all(user_home.join("Desktop")).unwrap();
        let dirs = LinuxDesktopDirs::from_env(&user_home, None, None);
        let exe = Path::new("/opt/osminiai/osminiai");
        let osminiai_home = tmp.path().join("my data").join(".osminiai");

        let mut result = json!({"ok": true, "home": &osminiai_home});
        apply_linux_desktop_entries(&dirs, exe, &osminiai_home, true, true, false, &mut result)
            .unwrap();

        let app_file = user_home.join(".local").join("share").join("applications").join("osminiai.desktop");
        let desktop_file = user_home.join("Desktop").join("osminiai.desktop");
        let autostart_file = user_home.join(".config").join("autostart").join("osminiai.desktop");

        assert!(app_file.is_file());
        assert!(desktop_file.is_file());
        assert!(autostart_file.is_file());
        assert_eq!(result["start_menu"], "installed");
        assert_eq!(result["shortcut"], "installed");
        assert_eq!(result["autostart"], "installed");
        assert_eq!(result["start_menu_path"], json!(&app_file));
        assert_eq!(result["shortcut_path"], json!(&desktop_file));
        assert_eq!(result["autostart_path"], json!(&autostart_file));
        let paths = result["paths"].as_array().unwrap();
        assert_eq!(paths.len(), 3);

        let app_text = fs::read_to_string(&app_file).unwrap();
        assert!(app_text.contains("[Desktop Entry]"));
        assert!(app_text.contains("Name=OSminiAI"));
        assert!(app_text.contains(&format!(
            "Exec=/opt/osminiai/osminiai --home {}",
            desktop_exec_arg(&osminiai_home)
        )));
        assert!(!app_text.contains("X-GNOME-Autostart-enabled=true"));

        let autostart_text = fs::read_to_string(&autostart_file).unwrap();
        assert!(autostart_text.contains("X-GNOME-Autostart-enabled=true"));

        let mut uninstall_result = json!({"ok": true, "home": &osminiai_home});
        apply_linux_desktop_entries(
            &dirs,
            exe,
            &osminiai_home,
            false,
            false,
            true,
            &mut uninstall_result,
        )
        .unwrap();

        assert!(!app_file.exists());
        assert!(!desktop_file.exists());
        assert!(!autostart_file.exists());
        assert_eq!(uninstall_result["start_menu"], "removed");
        assert_eq!(uninstall_result["shortcut"], "removed");
        assert_eq!(uninstall_result["autostart"], "removed");
        assert_eq!(uninstall_result["removed_paths"].as_array().unwrap().len(), 3);

        // Second uninstall is clean and idempotent.
        let mut second = json!({"ok": true, "home": &osminiai_home});
        apply_linux_desktop_entries(&dirs, exe, &osminiai_home, false, false, true, &mut second)
            .unwrap();
        assert_eq!(second["removed_paths"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn linux_desktop_entries_respect_xdg_dirs_and_skip_missing_desktop() {
        let tmp = tempfile::tempdir().unwrap();
        let user_home = tmp.path().join("home");
        fs::create_dir_all(&user_home).unwrap();
        let xdg_data = tmp.path().join("xdg-data");
        let xdg_config = tmp.path().join("xdg-config");
        let dirs = LinuxDesktopDirs::from_env(&user_home, Some(&xdg_data), Some(&xdg_config));

        let mut result = json!({"ok": true});
        apply_linux_desktop_entries(
            &dirs,
            Path::new("/usr/local/bin/osminiai"),
            Path::new("/var/lib/osminiai"),
            true,
            true,
            false,
            &mut result,
        )
        .unwrap();

        assert!(xdg_data.join("applications").join("osminiai.desktop").is_file());
        assert!(xdg_config.join("autostart").join("osminiai.desktop").is_file());
        assert!(!user_home.join("Desktop").join("osminiai.desktop").exists());
        assert_eq!(result["start_menu"], "installed");
        assert_eq!(result["shortcut"], "skipped");
        assert_eq!(result["autostart"], "installed");
        assert_eq!(result["paths"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn voice_runtime_uses_automatic_library_discovery() {
        if env::var_os("OSMINIAI_ORT_DYLIB").is_some() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        assert!(!runtime(tmp.path()));

        #[cfg(target_os = "linux")]
        {
            fs::write(tmp.path().join("libonnxruntime.so"), b"\x7fELFstub").unwrap();
            assert!(runtime(tmp.path()));
        }

        #[cfg(windows)]
        {
            fs::write(tmp.path().join("onnxruntime.dll"), b"MZstub").unwrap();
            assert!(runtime(tmp.path()));
        }
    }
}
