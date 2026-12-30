use super::launch::coder_program;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

// Display name, CLI, additional evidence of installation.
pub(super) const TOOLS: &[(&str, &str, &str)] = &[
    ("Codex", "codex", ".codex"),
    ("OpenCode", "opencode", ".local/share/opencode"),
    ("Claude", "claude", ".claude"),
    ("Antigravity", "agy", ".gemini/antigravity"),
    ("Gemini", "gemini", ".gemini"),
    ("Cursor Agent", "cursor-agent", ".cursor"),
    ("Aider", "aider", ".aider.conf.yml"),
    ("Qwen", "qwen", ".qwen"),
    ("Kimi", "kimi", ".kimi"),
    ("Goose", "goose", ".config/goose"),
    ("Crush", "crush", ".config/crush"),
    ("Amp", "amp", ".config/amp"),
    ("Cline", "cline", ".cline"),
    ("Continue", "cn", ".continue"),
    ("Ollama", "ollama", ".ollama"),
    ("LM Studio", "lms", ".lmstudio"),
    ("Grok", "grok", ".grok"),
    ("Copilot", "copilot", ".copilot"),
];

fn children(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
}
fn model(home: &Path) -> Option<String> {
    let root = home.join(".ollama/models/manifests");
    for registry in children(&root) {
        for namespace in children(&registry) {
            for dir in children(&namespace) {
                for tag in fs::read_dir(&dir).into_iter().flatten().flatten() {
                    if tag.file_type().is_ok_and(|t| t.is_file()) {
                        let mut parts = vec![];
                        if registry.file_name()? != "registry.ollama.ai" {
                            parts.push(registry.file_name()?.to_str()?);
                        }
                        if namespace.file_name()? != "library" {
                            parts.push(namespace.file_name()?.to_str()?);
                        }
                        parts.push(dir.file_name()?.to_str()?);
                        return Some(format!("{}:{}", parts.join("/"), tag.file_name().to_str()?));
                    }
                }
            }
        }
    }
    None
}

// PE32 and PE32+ store Subsystem 68 bytes into the optional header.
// Read only the header fields needed to distinguish desktop and console apps.
fn gui_subsystem(path: &Path) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    file.seek(SeekFrom::Start(0x3c))?;
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes)?;
    file.seek(SeekFrom::Start(u32::from_le_bytes(bytes) as u64))?;
    file.read_exact(&mut bytes)?;
    if &bytes != b"PE\0\0" {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    file.seek(SeekFrom::Current(20 + 68))?;
    let mut subsystem = [0; 2];
    file.read_exact(&mut subsystem)?;
    Ok(u16::from_le_bytes(subsystem) == 2)
}

#[derive(Default)]
pub(super) struct Search {
    pub home: PathBuf,
    pub bins: Vec<PathBuf>,
    pub apps: Vec<PathBuf>,
    pub program_roots: Vec<PathBuf>,
}
impl Search {
    pub fn system() -> Self {
        let mut s = Self {
            home: env::home_dir().unwrap_or_default(),
            bins: env::split_paths(&env::var_os("PATH").unwrap_or_default())
                .filter(|p| !p.as_os_str().is_empty())
                .collect(),
            ..Default::default()
        };
        s.user_bins();
        if cfg!(windows) {
            let local = env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| s.home.join("AppData/Local"));
            let roaming = env::var_os("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| s.home.join("AppData/Roaming"));
            s.bins.push(roaming.join("npm"));
            for path in [
                "pnpm",
                "Yarn/bin",
                "Microsoft/WinGet/Links",
                "Programs/Ollama",
            ] {
                s.bins.push(local.join(path))
            }
            s.apps.extend([local.clone(), roaming]);
            for root in [
                Some(local.join("Programs")),
                env::var_os("ProgramFiles").map(PathBuf::from),
                env::var_os("ProgramFiles(x86)").map(PathBuf::from),
            ]
            .into_iter()
            .flatten()
            {
                s.program_roots.push(root.clone());
                s.apps.push(root.clone());
                s.bins.extend(children(&root));
                s.bins.push(root);
            }
        } else {
            s.bins.extend(
                ["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin", "/opt"].map(PathBuf::from),
            );
            s.apps.extend([
                PathBuf::from("/Applications"),
                s.home.join("Applications"),
                "/opt".into(),
            ]);
        }
        if let Some(prefix) = env::var_os("NPM_CONFIG_PREFIX") {
            s.bins.push(if cfg!(windows) {
                prefix.into()
            } else {
                PathBuf::from(prefix).join("bin")
            });
        }
        s.add_portable_tools(&crate::config::default_home());
        s.bins.retain(|p| p.is_dir());
        s
    }
    pub fn for_home(osminiai_home: &Path) -> Self {
        let mut s = Self::system();
        s.add_portable_tools(osminiai_home);
        s.bins.retain(|p| p.is_dir());
        s
    }
    pub fn add_portable_tools(&mut self, osminiai_home: &Path) {
        for tool in crate::tools::list_installed(osminiai_home) {
            if let Some(dir) = Path::new(&tool.binary).parent() {
                if !dir.as_os_str().is_empty() && !self.bins.iter().any(|p| p == dir) {
                    self.bins.push(dir.to_path_buf());
                }
            }
        }
    }
    pub fn user_bins(&mut self) {
        for dir in [
            ".local/bin",
            ".cargo/bin",
            ".bun/bin",
            ".npm-global/bin",
            ".volta/bin",
            ".local/share/pnpm",
            ".lmstudio/bin",
            ".gemini/antigravity/bin",
            "scoop/shims",
            ".local/pipx/bin",
        ] {
            self.bins.push(self.home.join(dir))
        }
    }
    pub fn candidates<'a>(&'a self, cli: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
        let extensions: &[&str] = if cfg!(windows) {
            &[".exe", ".com", ".cmd", ".bat"]
        } else {
            &[""]
        };
        self.bins
            .iter()
            .flat_map(move |dir| {
                extensions
                    .iter()
                    .map(move |ext| dir.join(format!("{cli}{ext}")))
            })
            .filter(|p| executable(p))
    }
    pub fn inspect(&self, name: &str, cli: &str, config: &str) -> Option<Agent> {
        let mut seen = false;
        let mut program = self.candidates(cli).find_map(|path| {
            seen = true;
            // Desktop executables in application folders can share the CLI basename.
            if path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
                && gui_subsystem(&path).unwrap_or_else(|_| {
                    matches!(
                        cli,
                        "agy" | "claude" | "opencode" | "grok" | "codex" | "kimi"
                    ) && self.program_roots.iter().any(|root| path.starts_with(root))
                })
            {
                return None;
            }
            coder_program(&path).ok()
        });
        let app = match cli {
            "grok" => "Grok Bot",
            "cursor-agent" => "Cursor",
            _ => name,
        };
        if !seen
            && !(cli == "agy" && self.candidates("antigravity").next().is_some())
            && !(cli == "aider"
                && [".aider.chat.history.md", ".aider.input.history"]
                    .iter()
                    .any(|f| self.home.join(f).is_file()))
            && !self.home.join(config).exists()
            && !self.home.join(format!(".{cli}")).exists()
            && !self.home.join(".config").join(cli).is_dir()
            && !self.apps.iter().any(|root| {
                [app, name, cli].iter().any(|n| {
                    root.join(n).is_dir()
                        || root.join(format!("{n}.app")).is_dir()
                        || root.join(format!("{n}.exe")).is_file()
                })
            })
        {
            return None;
        }
        let executable = program.clone();
        let mut note = if program.is_some() {
            ""
        } else if seen {
            "Installed, but OSminiAI needs a command-line executable instead of this desktop app or unsupported launcher"
        } else if cli == "agy" {
            // Also shown when only a saved folder exists, so don't claim the app is present.
            "Not installed · Needs the agy command-line tool (the Antigravity desktop app alone isn’t enough)"
        } else {
            "Not installed · Its command-line tool isn’t on this computer"
        };
        if cli == "ollama" && program.is_some() {
            if let Some(m) = env::var("OSMINIAI_OLLAMA_MODEL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| model(&self.home))
            {
                program.as_mut()?.extend(["run".into(), m]);
            } else {
                program = None;
                note = "No model downloaded";
            }
        }
        Some(Agent {
            program,
            note,
            executable,
        })
    }
}
pub(super) struct Agent {
    pub executable: Option<Vec<String>>,
    pub program: Option<Vec<String>>,
    pub note: &'static str,
}
pub(super) fn executable(p: &Path) -> bool {
    let Ok(m) = p.metadata() else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if m.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    m.is_file()
}

#[cfg(test)]
#[test]
fn ollama_manifest_name() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(model(home.path()), None);
    let dir = home
        .path()
        .join(".ollama/models/manifests/registry.ollama.ai/abliterant/qwen3.5-rana");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("9b"), "{}").unwrap();
    assert_eq!(
        model(home.path()).as_deref(),
        Some("abliterant/qwen3.5-rana:9b")
    );
}

#[cfg(test)]
#[test]
fn portable_tools_in_home_are_discovered() {
    let home = tempfile::tempdir().unwrap();
    let suffix = std::env::consts::EXE_SUFFIX;
    let ollama_bin = home.path().join(format!("tools/ollama/bin/ollama{suffix}"));
    let node_bin = home.path().join(format!("tools/node/node-v22-linux-x64/bin/node{suffix}"));
    for (name, bin) in [("ollama", &ollama_bin), ("node", &node_bin)] {
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(bin, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(bin, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let manifest = serde_json::json!({
            "name": name,
            "path": home.path().join("tools").join(name).display().to_string(),
            "binary": bin.display().to_string(),
            "source": "test"
        });
        fs::write(
            home.path().join("tools").join(name).join("osminiai-tool.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
    }
    let mut search = Search::default();
    search.add_portable_tools(home.path());
    assert!(search.candidates("ollama").any(|p| p == ollama_bin));
    assert!(search.candidates("node").any(|p| p == node_bin));
}
