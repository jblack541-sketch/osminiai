use crate::{companion::team, OsMiniError as E, Result};
use serde_json::{json, Value};
use std::{env, fs, path::Path};

fn runtime(dir: &Path) -> bool {
    if cfg!(windows) {
        dir.join("onnxruntime.dll").is_file()
    } else {
        env::var_os("OSMINIAI_ORT_DYLIB").is_some_and(|p| Path::new(&p).is_file())
    }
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
        path,
        true,
        "Add the OSminiAI executable directory to PATH",
    );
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
        "Run osminiai setup --voice or set OSMINIAI_ORT_DYLIB on Unix",
    );
    if cfg!(windows) {
        let system = std::path::PathBuf::from(env::var_os("SystemRoot").unwrap_or_default())
            .join("System32");
        add("vc_runtime",["vcruntime140.dll","msvcp140.dll"].iter().all(|n|system.join(n).is_file()),true,"Install the Microsoft Visual C++ Redistributable (x64): https://aka.ms/vs/17/release/vc_redist.x64.exe");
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
) -> Result<()> {
    fs::create_dir_all(home)?;
    let mut result = json!({"ok":true,"home":home});
    for (key, requested, folder) in [
        ("shortcut", shortcut, "DesktopDirectory"),
        ("autostart", autostart, "Startup"),
    ] {
        if !requested {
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
            $s.TargetPath=$env:OSM_TARGET
            $s.Arguments='--home "'+$env:OSM_HOME+'"'
            $s.Save()
        "#;
        let status = std::process::Command::new("powershell.exe")
            .env("OSM_TARGET", if desktop.is_file() { desktop } else { exe })
            .env("OSM_FOLDER", folder)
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
        result[key] = json!("installed");
    }
    if voice {
        let dir = home.join("models/kokoro");
        if cfg!(windows) || runtime(&dir) {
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
