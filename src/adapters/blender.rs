use std::path::Path;

pub fn render_args(scene: &Path, output: &Path, frame: Option<i32>) -> Vec<String> {
    let mut args = vec![
        "-b".into(),
        scene.display().to_string(),
        "-o".into(),
        output.display().to_string(),
    ];
    if let Some(frame) = frame {
        args.push("-f".into());
        args.push(frame.to_string());
    } else {
        args.push("-f".into());
        args.push("1".into());
    }
    args
}

pub fn python_args(scene: Option<&Path>, script: &Path, extra: &[String]) -> Vec<String> {
    let mut args = vec!["-b".into()];
    if let Some(scene) = scene {
        args.push(scene.display().to_string());
    }
    args.push("--python".into());
    args.push(script.display().to_string());
    if !extra.is_empty() {
        args.push("--".into());
        args.extend(extra.iter().cloned());
    }
    args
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
}
