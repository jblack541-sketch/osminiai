use crate::error::{OsMiniError, Result};
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct BlenderRenderOpts {
    pub frame: Option<i32>,
    pub frame_start: Option<i32>,
    pub frame_end: Option<i32>,
    pub animation: bool,
    pub engine: Option<String>,
    pub device: Option<String>,
}

impl BlenderRenderOpts {
    pub fn from_args(args: &Value) -> Result<Self> {
        let engine = args
            .get("engine")
            .and_then(|v| v.as_str())
            .map(normalize_engine)
            .transpose()?;
        let device = args
            .get("device")
            .and_then(|v| v.as_str())
            .map(normalize_device)
            .transpose()?;
        Ok(Self {
            frame: args.get("frame").and_then(|v| v.as_i64()).map(|n| n as i32),
            frame_start: args
                .get("frame_start")
                .and_then(|v| v.as_i64())
                .map(|n| n as i32),
            frame_end: args
                .get("frame_end")
                .and_then(|v| v.as_i64())
                .map(|n| n as i32),
            animation: args
                .get("animation")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            engine,
            device,
        })
    }

    pub fn needs_bootstrap(&self) -> bool {
        self.engine.is_some() || self.device.is_some()
    }

    pub fn is_range(&self) -> bool {
        self.animation || self.frame_start.is_some() || self.frame_end.is_some()
    }
}

pub fn render_args(scene: &Path, output: &Path, frame: Option<i32>) -> Vec<String> {
    render_args_with(
        scene,
        output,
        &BlenderRenderOpts {
            frame,
            ..BlenderRenderOpts::default()
        },
        None,
    )
}

pub fn render_args_with(
    scene: &Path,
    output: &Path,
    opts: &BlenderRenderOpts,
    bootstrap: Option<&Path>,
) -> Vec<String> {
    let mut args = vec!["-b".into(), dunce::simplified(scene).display().to_string()];
    if let Some(engine) = &opts.engine {
        // Blender 4.2-4.5 renamed BLENDER_EEVEE -> BLENDER_EEVEE_NEXT, while 3.x/4.0-4.1/5.x
        // use BLENDER_EEVEE. When our bootstrap script is attached, let it pick the supported
        // EEVEE enum id instead of passing -E BLENDER_EEVEE which fails before --python runs.
        if engine != "EEVEE" || bootstrap.is_none() {
            args.push("-E".into());
            args.push(engine_flag(engine));
        }
    }
    if let Some(script) = bootstrap {
        args.push("--python".into());
        args.push(dunce::simplified(script).display().to_string());
    }
    args.push("-o".into());
    args.push(dunce::simplified(output).display().to_string());
    if opts.is_range() {
        let start = opts.frame_start.or(opts.frame).unwrap_or(1);
        let end = opts.frame_end.or(opts.frame_start).or(opts.frame).unwrap_or(start);
        args.push("-s".into());
        args.push(start.to_string());
        args.push("-e".into());
        args.push(end.to_string());
        args.push("-a".into());
    } else if let Some(frame) = opts.frame {
        args.push("-f".into());
        args.push(frame.to_string());
    } else {
        args.push("-f".into());
        args.push("1".into());
    }
    if let Some(device) = &opts.device {
        args.push("--".into());
        args.push("--cycles-device".into());
        args.push(device.clone());
    }
    args
}

pub fn python_args(scene: Option<&Path>, script: &Path, extra: &[String]) -> Vec<String> {
    let mut args = vec!["-b".into()];
    if let Some(scene) = scene {
        args.push(dunce::simplified(scene).display().to_string());
    }
    args.push("--python".into());
    args.push(dunce::simplified(script).display().to_string());
    if !extra.is_empty() {
        args.push("--".into());
        args.extend(extra.iter().cloned());
    }
    args
}

pub fn bootstrap_script(opts: &BlenderRenderOpts) -> String {
    let engine = opts.engine.clone().unwrap_or_default();
    let device = opts.device.clone().unwrap_or_default();
    format!(
        r#"import bpy

engine = {engine:?}
device = {device:?}

def set_engine(name):
    if not name:
        return
    mapping = {{
        "EEVEE": ["BLENDER_EEVEE_NEXT", "BLENDER_EEVEE"],
        "CYCLES": ["CYCLES"],
        "WORKBENCH": ["BLENDER_WORKBENCH"],
    }}
    scenes = list(bpy.data.scenes) if getattr(bpy.data, "scenes", None) else [bpy.context.scene]
    candidates = mapping.get(name, [name])
    applied = False
    for scene in scenes:
        available = [item.identifier for item in scene.render.bl_rna.properties["engine"].enum_items]
        picked = None
        for candidate in candidates:
            if candidate in available:
                picked = candidate
                break
        if picked is not None:
            scene.render.engine = picked
            applied = True
            continue
        for candidate in candidates:
            try:
                scene.render.engine = candidate
                applied = True
                break
            except Exception:
                continue
    if not applied:
        raise RuntimeError(f"Blender render engine {{name}} is not available (tried {{candidates}})")

def set_device(name):
    if not name:
        return
    scene = bpy.context.scene
    if name == "CPU":
        if hasattr(scene, "cycles"):
            scene.cycles.device = "CPU"
        return
    try:
        prefs = bpy.context.preferences.addons["cycles"].preferences
        prefs.compute_device_type = name
        prefs.get_devices()
        for item in prefs.devices:
            item.use = item.type == name or item.type != "CPU"
        scene.cycles.device = "GPU"
    except Exception:
        pass

set_engine(engine)
set_device(device)
"#
    )
}

/// Add a Python startup step that captures output from the Microsoft Store launcher.
pub(crate) fn silent_launcher_args(args: &[String], out: &Path, err: &Path) -> Result<Vec<String>> {
    // JSON strings are valid Python strings for these paths when written as ASCII
    // or with forward slashes; keep non-ASCII characters escaped.
    fn py(path: &Path) -> String {
        let text = dunce::simplified(path).to_string_lossy().replace('\\', "/");
        let mut encoded = String::from("\"");
        for c in text.chars() {
            match c {
                '"' => encoded.push_str("\\\""),
                c if c.is_ascii() && !c.is_control() => encoded.push(c),
                c => encoded.push_str(&format!("\\U{:08x}", c as u32)),
            }
        }
        encoded.push('"');
        encoded
    }
    let o = py(out);
    let e = py(err);
    let expr = format!(concat!(
        "import os, sys\n",
        "for _fd, _p, _n in ((1, {o}, 'stdout'), (2, {e}, 'stderr')):\n",
        "    _h = os.open(_p, os.O_WRONLY | os.O_CREAT | os.O_TRUNC)\n",
        "    try:\n",
        "        os.dup2(_h, _fd)\n",
        "    except OSError:\n",
        "        pass\n",
        "    setattr(sys, _n, os.fdopen(_h, 'w', buffering=1, encoding='utf-8', errors='replace'))\n",
    ), o = o, e = e);
    let mut result: Vec<String> = vec![
        "-b".into(),
        "--python-expr".into(),
        expr,
    ];
    // Blender reloads no Python state when opening a file, but re-run the capture
    // after loading a scene in case the scene changed output. Keep the user's order.
    result.extend(args.iter().cloned());
    if !args.iter().take_while(|a| a.as_str() != "--").any(|a| a == "-b" || a == "--background") {
        return Err(OsMiniError::Invalid(
            "The Microsoft Store version of Blender is only started in background mode.".into(),
        ));
    }
    Ok(result)
}

fn normalize_engine(raw: &str) -> Result<String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "EEVEE" | "BLENDER_EEVEE" | "BLENDER_EEVEE_NEXT" => Ok("EEVEE".into()),
        "CYCLES" => Ok("CYCLES".into()),
        "WORKBENCH" | "BLENDER_WORKBENCH" => Ok("WORKBENCH".into()),
        other => Err(OsMiniError::Invalid(format!(
            "unsupported Blender engine '{other}' (use EEVEE, CYCLES, or WORKBENCH)"
        ))),
    }
}

fn normalize_device(raw: &str) -> Result<String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "OPTIX" | "CUDA" | "HIP" | "METAL" | "CPU" | "ONEAPI" => {
            Ok(raw.trim().to_ascii_uppercase())
        }
        other => Err(OsMiniError::Invalid(format!(
            "unsupported Blender device '{other}' (use OPTIX, CUDA, HIP, METAL, or CPU)"
        ))),
    }
}

fn engine_flag(engine: &str) -> String {
    match engine {
        "EEVEE" => "BLENDER_EEVEE".into(),
        "WORKBENCH" => "BLENDER_WORKBENCH".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_uses_background_mode() {
        let args = render_args(Path::new("scene.blend"), Path::new("out.png"), Some(3));
        assert_eq!(args[0], "-b");
        assert!(args.contains(&"scene.blend".into()));
        assert!(args.windows(2).any(|w| w[0] == "-f" && w[1] == "3"));
    }

    #[test]
    fn render_supports_frame_range_engine_and_device() {
        let opts = BlenderRenderOpts {
            frame_start: Some(2),
            frame_end: Some(5),
            animation: true,
            engine: Some("CYCLES".into()),
            device: Some("OPTIX".into()),
            ..BlenderRenderOpts::default()
        };
        let args = render_args_with(
            Path::new("scene.blend"),
            Path::new("out.png"),
            &opts,
            Some(Path::new("osminiai_blender_bootstrap.py")),
        );
        assert!(args.windows(2).any(|w| w[0] == "-E" && w[1] == "CYCLES"));
        assert!(args.windows(2).any(|w| w[0] == "-s" && w[1] == "2"));
        assert!(args.windows(2).any(|w| w[0] == "-e" && w[1] == "5"));
        assert!(args.iter().any(|a| a == "-a"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--python" && w[1] == "osminiai_blender_bootstrap.py"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--cycles-device" && w[1] == "OPTIX"));
        let script = bootstrap_script(&opts);
        assert!(script.contains("CYCLES"));
        assert!(script.contains("OPTIX"));
    }

    #[test]
    fn eevee_with_bootstrap_omits_cli_engine_flag_for_blender_42_compat() {
        let opts = BlenderRenderOpts {
            engine: Some("EEVEE".into()),
            ..BlenderRenderOpts::default()
        };
        let args = render_args_with(
            Path::new("scene.blend"),
            Path::new("out.png"),
            &opts,
            Some(Path::new("osminiai_blender_bootstrap.py")),
        );
        assert!(!args.iter().any(|a| a == "-E" || a == "BLENDER_EEVEE"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--python" && w[1] == "osminiai_blender_bootstrap.py"));
        let script = bootstrap_script(&opts);
        assert!(script.contains("BLENDER_EEVEE_NEXT"));
        assert!(script.contains("BLENDER_EEVEE"));
        assert!(script.contains("enum_items"));
    }

    #[test]
    fn python_passes_script_and_separator() {
        let args = python_args(
            Some(Path::new("scene.blend")),
            Path::new("tool.py"),
            &["out.png".into()],
        );
        assert_eq!(args[0], "-b");
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--python" && w[1] == "tool.py"));
        assert!(args.contains(&"--".into()));
        assert_eq!(args.last().unwrap(), "out.png");
    }

    #[test]
    fn silent_launcher_capture_preserves_background_arguments() {
        let args = python_args(None, Path::new("user.py"), &["--version".into()]);
        let got = silent_launcher_args(&args, Path::new("capture-out.txt"), Path::new("capture-err.txt")).unwrap();
        assert_eq!(&got[..2], &["-b", "--python-expr"]);
        assert_eq!(&got[3..], &args[..]);
        #[cfg(unix)]
        {
            let checker = std::process::Command::new("python3")
                .args(["-c", "import ast,sys; ast.parse(sys.argv[1])", &got[2]])
                .output();
            if let Ok(result) = checker {
                assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            }
        }
        assert!(silent_launcher_args(&[], Path::new("o"), Path::new("e")).is_err());
    }
}
