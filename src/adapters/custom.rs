use crate::adapters::discover::CustomAdapterConfig;
use crate::error::{OsMiniError, Result};

pub fn check_custom_args(cfg: &CustomAdapterConfig, args: &[String]) -> Result<()> {
    if cfg.allowed_flags.iter().any(|f| f == "*") {
        return Ok(());
    }
    for arg in args {
        if arg.starts_with('-') {
            let flag = arg.split('=').next().unwrap_or(arg);
            if !cfg.allowed_flags.iter().any(|allowed| allowed == flag) {
                return Err(OsMiniError::Policy(format!(
                    "flag '{flag}' is not allowed for custom adapter '{}'",
                    cfg.name
                )));
            }
        }
        if arg.contains('\0') {
            return Err(OsMiniError::Invalid("argument contains NUL".into()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> CustomAdapterConfig {
        CustomAdapterConfig {
            name: "ffmpeg".into(),
            binary: "ffmpeg".into(),
            candidates: vec!["ffmpeg".into()],
            allowed_flags: vec!["-i".into(), "-y".into(), "-vf".into()],
            timeout_ms: Some(5_000),
        }
    }

    #[test]
    fn allows_configured_flags_and_positionals() {
        check_custom_args(
            &cfg(),
            &["-y".into(), "-i".into(), "in.mp4".into(), "out.mp4".into()],
        )
        .unwrap();
    }

    #[test]
    fn rejects_unknown_flags() {
        let err = check_custom_args(&cfg(), &["-filter_complex".into(), "x".into()]).unwrap_err();
        assert!(err.to_string().contains("not allowed"));
    }
}
