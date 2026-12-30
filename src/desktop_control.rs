//! Desktop leases and approvals share a cross-process lock. Never dispatch
//! through the general kernel, recorder, activity stream or task runner.
use crate::{
    host::{self, Mode},
    OsMiniError as E, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(windows)]
mod win;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(target_os = "linux", test))]
mod wayland;
#[cfg(any(target_os = "linux", test))]
mod wayland_dbus;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    apps: Vec<PathBuf>,
    generation: uuid::Uuid,
    screenshot_until: u64,
    input_until: u64,
    requests: Vec<Request>,
}
#[derive(Serialize, Deserialize)]
struct Request {
    id: String,
    expires: u64,
    approved: bool,
    action: Value,
}

fn locked<T>(home: &Path, f: impl FnOnce(&mut State, &Path) -> Result<T>) -> Result<T> {
    let root = home.canonicalize()?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(host::checked(&root, Path::new("desktop.guard"))?)?;
    let mut lock = fd_lock::RwLock::new(file);
    let _guard = lock.write()?;
    let path = host::checked(&root, Path::new("desktop-control.json"))?;
    let mut state: State = if path.try_exists()? {
        serde_json::from_slice(&fs::read(&path)?)?
    } else {
        State::default()
    };
    let t = now();
    state
        .requests
        .retain(|r| r.expires > t && r.expires <= t + 300);
    f(&mut state, &path)
}

pub(crate) const KEYS: &[&str] = &[
    "Enter",
    "Tab",
    "Escape",
    "Backspace",
    "Delete",
    "Left",
    "Up",
    "Right",
    "Down",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Ctrl+A",
    "Ctrl+C",
    "Ctrl+V",
    "Ctrl+X",
    "Ctrl+S",
    "Ctrl+Z",
    "Ctrl+Y",
];

fn forbidden(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let stem = if cfg!(windows) {
        let Some(stem) = name.strip_suffix(".exe") else {
            return true;
        };
        stem
    } else {
        if name.is_empty() {
            return true;
        }
        name.strip_suffix(".exe").unwrap_or(&name)
    };
    const BLOCKED: &str =
        "cmd powershell powershell_ise pwsh windowsterminal wt conhost openconsole
        wsl wslhost bash sh zsh dash fish csh tcsh ksh ash busybox tmux screen
        wscript cscript mshta node nodejs perl ruby py mintty putty
        wezterm wezterm-gui alacritty conemu conemu64 hyper tabby kitty git-bash
        xterm uxterm rxvt urxvt urxvtc gnome-terminal gnome-terminal-server konsole
        xfce4-terminal lxterminal mate-terminal tilix terminator foot sakura qterminal
        guake tilda terminology st ghostty rio
        chrome google-chrome google-chrome-stable msedge msedgewebview2 firefox firefox-esr
        firefox-bin brave opera vivaldi iexplore chromium chromium-browser epiphany librewolf waterfox
        explorer regedit taskmgr mmc systemsettings control consent runas
        sudo su pkexec doas gksudo kdesudo ssh sshd xdg-open
        mstsc msrdc msra rdclient remotedesktop quickassist remoting_host parsecd parsec
        remmina xfreerdp rdesktop x11vnc xvnc x0vncserver
        dwagent logmein remote_assistance_host rutview rutserv nxplayer rdcman mremoteng";
    const PREFIXES: &str =
        "python polkit teamviewer anydesk rustdesk vnc winvnc tvn tigervnc ultravnc realvnc
        splashtop screenconnect remotepc supremo ammyy aeroadmin radmin remoteutilities dwservice
        nomachine chromoting chrome_remote_desktop remoteviewer tightvnc";
    crate::native::self_named(path)
        || BLOCKED.split_ascii_whitespace().any(|name| name == stem)
        || PREFIXES
            .split_ascii_whitespace()
            .any(|prefix| stem.starts_with(prefix))
}

#[cfg(any(windows, target_os = "linux", test))]
fn custom_allowed(image: &Path, apps: &[PathBuf]) -> bool {
    !forbidden(image) && apps.iter().any(|p| p == image)
}

pub(crate) fn app(home: &Path, path: PathBuf, add: bool) -> Result<Value> {
    if !path.is_absolute() {
        return Err(E::Invalid("expected full executable path".into()));
    }
    let canonical = if add {
        let resolved = path.canonicalize()?;
        if !resolved.is_file()
            || forbidden(&path)
            || forbidden(&resolved)
            || resolved.to_str().is_none()
        {
            return Err(E::Permission(
                "unsupported or blocked desktop executable".into(),
            ));
        }
        crate::native::check_executable(&resolved)?;
        resolved
    } else {
        // Allow removal by the stored path even after uninstall.
        path.canonicalize().unwrap_or_else(|_| path.clone())
    };
    locked(home, |s, file| {
        if add {
            if !s.apps.contains(&canonical) {
                s.apps.push(canonical)
            }
        } else if s.apps.contains(&path) {
            s.apps.retain(|p| p != &path)
        } else {
            s.apps.retain(|p| p != &canonical)
        }
        s.generation = uuid::Uuid::new_v4();
        s.requests.clear();
        host::save(file, s)?;
        Ok(json!({"apps":s.apps}))
    })
}

pub(crate) fn shutdown() {
    #[cfg(target_os = "linux")]
    wayland::close_cached_session();
}

pub(crate) fn configure(home: &Path, power: &str) -> Result<Value> {
    if !cfg!(any(windows, target_os = "linux")) && power != "off" {
        return Err(unsupported());
    }
    locked(home, |s, path| {
        match power {
            "off" => {
                s.input_until = 0;
                s.screenshot_until = 0;
                #[cfg(target_os = "linux")]
                wayland::close_cached_session();
            }
            "input" => s.input_until = now() + 600,
            "screenshot" => s.screenshot_until = now() + 600,
            _ => return Err(E::Invalid("expected screenshot, input or off".into())),
        }
        s.generation = uuid::Uuid::new_v4();
        s.requests.clear();
        host::save(path, s)?;
        Ok(json!({"input_until":s.input_until,"screenshot_until":s.screenshot_until}))
    })
}
fn unsupported() -> E {
    E::msg("Desktop control is not supported yet on this platform")
}
pub(crate) fn show(home: &Path) -> Result<Value> {
    if !home.join("desktop-control.json").try_exists()? {
        return Ok(json!(State::default()));
    }
    locked(home, |s, _| {
        s.requests.retain(|r| !r.approved);
        Ok(json!(s))
    })
}
pub(crate) fn decide(home: &Path, id: &str, decision: Mode) -> Result<Value> {
    locked(home, |s, path| {
        let i = s
            .requests
            .iter()
            .position(|r| r.id == id && !r.approved)
            .ok_or_else(|| E::Invalid("unknown or expired desktop request".into()))?;
        match decision {
            Mode::Allow => s.requests[i].approved = true,
            Mode::Deny => {
                s.requests.remove(i);
            }
            Mode::Ask => return Err(E::Invalid("expected allow or deny".into())),
        }
        host::save(path, s)?;
        Ok(json!({"decision":decision}))
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn call(_: &Path, _: &str, _: Value) -> Result<Value> {
    Err(unsupported())
}

#[cfg(any(windows, target_os = "linux", test))]
mod policy {
    use super::*;
    #[derive(Deserialize)]
    #[serde(tag = "tool", content = "args", deny_unknown_fields)]
    pub(super) enum Operation {
        #[serde(rename = "desktop_windows")]
        Windows {},
        #[serde(rename = "desktop_screenshot")]
        Screenshot {},
        #[serde(rename = "desktop_click")]
        Click { target: String, x: i32, y: i32 },
        #[serde(rename = "desktop_right_click")]
        Right { target: String, x: i32, y: i32 },
        #[serde(rename = "desktop_double_click")]
        Double { target: String, x: i32, y: i32 },
        #[serde(rename = "desktop_scroll")]
        Scroll {
            target: String,
            x: i32,
            y: i32,
            steps: i8,
        },
        #[serde(rename = "desktop_key")]
        Key { target: String, key: String },
        #[serde(rename = "desktop_type")]
        Type { target: String, text: String },
    }
    pub(super) fn parse(action: &Value) -> Result<Operation> {
        let op: Operation = serde_json::from_value(action.clone())
            .map_err(|_| E::Invalid("invalid desktop arguments; use only listed keys".into()))?;
        if let Operation::Type { text, .. } = &op {
            if text.is_empty() || text.chars().count() > 256 || !visible(text) {
                return Err(E::Invalid("expected 1–256 printable characters".into()));
            }
        }
        match &op {
            Operation::Scroll { steps, .. } if !matches!(steps,-10..=-1|1..=10) => {
                return Err(E::Invalid("expected 1–10 signed wheel steps".into()))
            }
            Operation::Key { key, .. } if !KEYS.contains(&key.as_str()) => {
                return Err(E::Invalid("unsupported desktop key".into()))
            }
            _ => {}
        }
        Ok(op)
    }
    fn visible(s: &str) -> bool {
        !s.chars().any(|c|c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
    }
    impl Operation {
        pub(super) fn target(&self) -> Option<&str> {
            match self {
                Self::Click { target, .. }
                | Self::Right { target, .. }
                | Self::Double { target, .. }
                | Self::Scroll { target, .. }
                | Self::Key { target, .. }
                | Self::Type { target, .. } => Some(target),
                _ => None,
            }
        }
        pub(super) fn point(&self) -> Option<(i32, i32)> {
            match self {
                Self::Click { x, y, .. }
                | Self::Right { x, y, .. }
                | Self::Double { x, y, .. }
                | Self::Scroll { x, y, .. } => Some((*x, *y)),
                _ => None,
            }
        }
    }
    const BLOCKED_CLASSES: &[&str] = &[
        "consolewindowclass",
        "cascadia_hosting_window_class",
        "xterm",
        "uxterm",
        "rxvt",
        "urxvt",
        "gnome-terminal",
        "gnome-terminal-server",
        "konsole",
        "xfce4-terminal",
        "lxterminal",
        "mate-terminal",
        "tilix",
        "terminator",
        "alacritty",
        "kitty",
        "wezterm",
        "org.wezfurlong.wezterm",
        "foot",
        "sakura",
        "qterminal",
        "guake",
        "tilda",
        "st-256color",
        "firefox",
        "navigator",
        "google-chrome",
        "chromium",
        "chromium-browser",
        "brave-browser",
        "opera",
        "vivaldi-stable",
        "microsoft-edge",
        "epiphany",
    ];
    const LINUX_BUILTIN_EXES: &[&str] = &[
        "gedit",
        "gnome-text-editor",
        "mousepad",
        "leafpad",
        "featherpad",
        "kate",
        "kwrite",
        "pluma",
        "xed",
        "geany",
        "xedit",
        "gimp",
        "kolourpaint",
        "pinta",
        "xpaint",
        "drawing",
        "krita",
        "soffice.bin",
        "galculator",
        "gnome-calculator",
        "kcalc",
        "xcalc",
    ];
    pub(super) fn class_is_blocked(class: &str) -> bool {
        let lower = class.to_ascii_lowercase();
        BLOCKED_CLASSES.contains(&lower.as_str())
    }
    pub(super) fn is_linux_builtin(exe: &str) -> bool {
        LINUX_BUILTIN_EXES.contains(&exe)
    }
    // Positive identification only. Browser and terminal titles are mutable.
    pub(super) fn eligible(
        exe: &str,
        custom: bool,
        class: &str,
        title: &str,
        own: bool,
        elevated: bool,
        ordinary: bool,
    ) -> bool {
        ordinary
            && !own
            && !elevated
            && !title.is_empty()
            && visible(title)
            && !title.to_ascii_lowercase().contains("osminiai")
            && !class_is_blocked(class)
            && (custom
                || matches!(
                    (exe, class),
                    ("notepad.exe", "Notepad") | ("mspaint.exe", "MSPaintApp")
                )
                || is_linux_builtin(exe))
    }
    impl State {
        pub(super) fn deadline(&self, op: &Operation) -> Result<u64> {
            let until = match op {
                Operation::Windows {} => self.input_until.max(self.screenshot_until),
                Operation::Screenshot {} => self.screenshot_until,
                _ => self.input_until,
            };
            let t = now();
            if until <= t || until > t + 600 {
                return Err(E::Permission("desktop power disabled or expired".into()));
            }
            Ok(until)
        }
        pub(super) fn consume(
            &mut self,
            home: &Path,
            path: &Path,
            action: Value,
            until: u64,
        ) -> Result<u64> {
            let mut clean = action.clone();
            crate::secrets::Store::load(home)?.clean(&mut clean);
            if clean != action {
                return Err(E::Permission("secret in desktop request".into()));
            }
            let id = if let Some(i) = self.requests.iter().position(|r| r.action == action) {
                if self.requests[i].approved {
                    let r = self.requests.remove(i);
                    host::save(path, self)?;
                    return Ok(r.expires.min(until));
                }
                self.requests[i].id.clone()
            } else {
                if self.requests.len() >= 16 {
                    return Err(E::Permission("too many pending desktop actions".into()));
                }
                let id = format!("desktop-{}", uuid::Uuid::new_v4());
                self.requests.push(Request {
                    id: id.clone(),
                    expires: until.min(now() + 300),
                    approved: false,
                    action,
                });
                host::save(path, self)?;
                id
            };
            Err(E::Permission(format!("human approval required ({id}); review in Host settings or host show, then retry identically")))
        }
    }
}

// Recheck after potentially slow window operations. Turning off and back
// on invalidates even a consumed grant whose worker is still running.
#[cfg(any(windows, target_os = "linux", test))]
struct Permit<'a> {
    home: &'a Path,
    generation: uuid::Uuid,
    expiry: u64,
}
#[cfg(any(windows, target_os = "linux", test))]
impl Permit<'_> {
    fn run<T>(&self, effect: impl FnOnce() -> Result<T>) -> Result<T> {
        locked(self.home, |s, _| {
            if s.generation != self.generation || now() >= self.expiry {
                return Err(E::Permission(
                    "desktop permission revoked or expired".into(),
                ));
            }
            effect()
        })
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn call(home: &Path, name: &str, args: Value) -> Result<Value> {
    use policy::Operation::*;
    let mut action = json!({"tool":name,"args":args});
    let op = policy::parse(&action)?;
    let (generation, apps) = match locked(home, |s, _| {
        s.deadline(&op)?;
        Ok((s.generation, s.apps.clone()))
    }) {
        Ok(v) => v,
        Err(e) => {
            #[cfg(target_os = "linux")]
            wayland::close_cached_session();
            return Err(e);
        }
    };
    #[cfg(windows)]
    let _dpi = win::PhysicalPixels::enter()?;
    #[cfg(target_os = "linux")]
    linux::preflight_for(&op)?;
    match &op {
        Windows {} => {
            #[cfg(windows)]
            let raw = win::windows(&apps)?;
            #[cfg(target_os = "linux")]
            let raw = linux::windows(&apps)?;
            let list = crate::secrets::scrub(home, json!(raw));
            return locked(home, |s, _| {
                if generation != s.generation {
                    return Err(E::Permission("desktop settings changed".into()));
                }
                s.deadline(&op)?;
                Ok(json!({"type":"text","text":list.to_string()}))
            });
        }
        Screenshot {} => action["capture"] = json!("Entire primary screen, unredacted pixels"),
        _ => {
            #[cfg(windows)]
            let target_window = win::find(op.target().unwrap(), &apps)?;
            #[cfg(target_os = "linux")]
            let target_window = linux::find(op.target().unwrap(), &apps)?;
            action["window"] = json!(target_window);
            action["warning"]=json!("Ctrl+V pastes unknown clipboard content. Ctrl+S and file dialogs can read or write files.");
        }
    }
    let expiry = locked(home, |s, path| {
        if generation != s.generation {
            return Err(E::Permission("desktop settings changed".into()));
        }
        let until = s.deadline(&op)?;
        s.consume(home, path, action, until)
    })?;
    let permit = Permit {
        home,
        generation,
        expiry,
    };
    match op {
        Screenshot {} => {
            #[cfg(windows)]
            let image = win::capture(&permit)?;
            #[cfg(target_os = "linux")]
            let image = linux::capture(&permit)?;
            permit.run(|| Ok(image))
        }
        _ => {
            #[cfg(windows)]
            {
                win::input(&op, &apps, &permit)
            }
            #[cfg(target_os = "linux")]
            {
                linux::input(&op, &apps, &permit)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{policy::*, *};
    fn action(text: &str) -> Value {
        json!({"tool":"desktop_type","args":{"target":"a","text":text}})
    }
    fn request(home: &Path, a: Value) -> Result<u64> {
        locked(home, |s, path| {
            let until = s.deadline(&parse(&a)?)?;
            s.consume(home, path, a, until)
        })
    }
    fn grant_input(home: &Path) {
        locked(home, |s, path| {
            s.input_until = now() + 600;
            host::save(path, s)
        })
        .unwrap()
    }
    fn pending(home: &Path) -> String {
        show(home).unwrap()["requests"][0]["id"]
            .as_str()
            .unwrap()
            .into()
    }
    #[test]
    fn custom_paths_and_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let path = home.join("editor.exe");
        fs::write(&path, []).unwrap();
        let real = path.canonicalize().unwrap();
        assert!(app(home, "editor.exe".into(), true).is_err());
        host::admin(home, host::Action::DesktopAdd { path: path.clone() }).unwrap();
        assert_eq!(show(home).unwrap()["apps"], json!([real]));
        assert!(custom_allowed(&real, std::slice::from_ref(&real)));
        assert!(!custom_allowed(
            &home.join("other/editor.exe"),
            std::slice::from_ref(&real)
        ));
        assert!(!eligible(
            "editor.exe",
            true,
            "Editor",
            "Editor",
            false,
            true,
            true
        ));
        for name in "cmd powershell pwsh WindowsTerminal wt conhost wsl bash wscript cscript mshta python pythonw node chrome msedge firefox brave opera vivaldi explorer regedit taskmgr mmc SystemSettings control consent runas mstsc AnyDesk TeamViewer rustdesk vncviewer OSminiAI osminiai-desktop".split_whitespace(){
            let blocked=home.join(format!("{name}.EXE"));
            fs::write(&blocked,[]).unwrap();
            assert!(app(home,blocked.clone(),true).is_err(),"{name}");
            assert!(!custom_allowed(&blocked,std::slice::from_ref(&blocked)));
        }
        #[cfg(unix)]
        {
            let alias = home.join("alias.exe");
            std::os::unix::fs::symlink(home.join("cmd.EXE"), &alias).unwrap();
            assert!(app(home, alias, true).is_err());
        }
        grant_input(home);
        assert!(request(home, action("test")).is_err());
        let id = pending(home);
        fs::remove_file(&path).unwrap();
        host::admin(home, host::Action::DesktopRemove { path: real }).unwrap();
        assert!(decide(home, &id, Mode::Allow).is_err());
        assert_eq!(show(home).unwrap()["apps"], json!([]));
    }

    #[test]
    fn fixed_inputs_are_exact_and_single_use() {
        let key = |k: Value| json!({"tool":"desktop_key","args":{"target":"a","key":k}});
        for k in KEYS {
            assert_eq!(parse(&key(json!(k))).unwrap().target(), Some("a"))
        }
        for k in [
            json!("Win"),
            json!("Alt+Tab"),
            json!("Ctrl+R"),
            json!("Ctrl+Alt+Del"),
            json!(13),
        ] {
            assert!(parse(&key(k)).is_err())
        }
        let scroll = |steps| json!({"tool":"desktop_scroll","args":{"target":"a","x":1,"y":2,"steps":steps}});
        for n in [-11, 0, 11] {
            assert!(parse(&scroll(n)).is_err())
        }
        let click = |tool: &str| json!({"tool":tool,"args":{"target":"a","x":1,"y":2}});
        for (a, b) in [
            (click("desktop_right_click"), click("desktop_double_click")),
            (click("desktop_double_click"), click("desktop_click")),
            (scroll(-1), scroll(1)),
            (key(json!("Ctrl+V")), key(json!("Ctrl+S"))),
        ] {
            let op = parse(&a).unwrap();
            if !matches!(op, Operation::Key { .. }) {
                assert_eq!(op.point(), Some((1, 2)))
            }
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path();
            grant_input(home);
            assert!(request(home, a.clone()).is_err());
            decide(home, &pending(home), Mode::Allow).unwrap();
            assert!(request(home, b).is_err());
            assert!(request(home, a.clone()).is_ok());
            assert!(request(home, a).is_err());
        }
    }

    #[test]
    fn exact_once_and_revocable() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let a = action("type all of this");
        assert!(request(home, a.clone()).is_err());
        assert!(show(home).unwrap()["requests"]
            .as_array()
            .unwrap()
            .is_empty());
        grant_input(home);
        assert!(request(home, json!({"tool":"desktop_screenshot","args":{}})).is_err());
        assert!(request(home, a.clone()).is_err());
        let id = pending(home);
        assert_eq!(show(home).unwrap()["requests"][0]["action"], a);
        decide(home, &id, Mode::Allow).unwrap();
        assert!(decide(home, &id, Mode::Allow).is_err());
        assert!(request(home, action("different")).is_err());
        let mut other = a.clone();
        other["args"]["target"] = json!("b");
        assert!(request(home, other).is_err());
        assert!(request(home, a.clone()).is_ok());
        assert!(request(home, a.clone()).is_err());
        let id = pending(home);
        let permit = Permit {
            home,
            generation: locked(home, |s, _| Ok(s.generation)).unwrap(),
            expiry: now() + 60,
        };
        permit.run(|| Ok(())).unwrap();
        configure(home, "off").unwrap();
        assert!(permit.run(|| Ok(())).is_err());
        grant_input(home);
        assert!(decide(home, &id, Mode::Allow).is_err());
        assert!(request(home, a.clone()).is_err());
        decide(home, &pending(home), Mode::Allow).unwrap();
        locked(home, |s, p| {
            s.requests[0].expires = now();
            host::save(p, s)
        })
        .unwrap();
        assert!(request(home, a).is_err());
    }
    #[test]
    fn coordinates_capture_and_secret_filtering() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        grant_input(home);
        crate::secrets::update(
            home,
            "test".into(),
            Some((
                "env".into(),
                "test".into(),
                "TEST".into(),
                "private-token".into(),
            )),
        )
        .unwrap();
        assert!(request(home, action("private-token")).is_err());
        assert_eq!(show(home).unwrap()["requests"], json!([]));
        let click = |x| json!({"tool":"desktop_click","args":{"target":"a","x":x,"y":8}});
        assert!(request(home, click(10)).is_err());
        host::admin(
            home,
            host::Action::Decide {
                id: pending(home),
                decision: Mode::Allow,
            },
        )
        .unwrap();
        assert!(request(home, click(11)).is_err());
        assert!(request(home, click(10)).is_ok());
        configure(home, "off").unwrap();
        locked(home, |s, p| {
            s.screenshot_until = now() + 600;
            host::save(p, s)
        })
        .unwrap();
        assert!(request(home, click(10)).is_err());
        let capture = json!({"tool":"desktop_screenshot","args":{}});
        assert!(request(home, capture.clone()).is_err());
        decide(home, &pending(home), Mode::Allow).unwrap();
        assert!(request(home, capture.clone()).is_ok());
        assert!(request(home, capture).is_err());
    }

    #[test]
    fn only_literal_input_and_known_targets() {
        for (exe, class) in [
            ("chrome.exe", "Chrome_WidgetWin_1"),
            ("cmd.exe", "ConsoleWindowClass"),
            ("WindowsTerminal.exe", "CASCADIA_HOSTING_WINDOW_CLASS"),
            ("osminiai.exe", "Notepad"),
        ] {
            assert!(!eligible(exe, false, class, "Editor", false, false, true))
        }
        let ok = |title, own, elevated, ordinary| {
            eligible(
                "notepad.exe",
                false,
                "Notepad",
                title,
                own,
                elevated,
                ordinary,
            )
        };
        assert!(ok("Editor", false, false, true));
        assert!(!ok("OSminiAI dashboard", false, false, true));
        assert!(!ok("Editor", true, false, true));
        assert!(!ok("Editor", false, true, true));
        assert!(!ok("Editor", false, false, false));
        for chord in ["Win", "Win+R", "Ctrl+Alt+Del"] {
            let mut a = action("a");
            a["args"]["keys"] = json!(chord);
            assert!(parse(&a).is_err());
            assert!(parse(&json!({"tool":"desktop_key","args":{"key":chord}})).is_err());
        }
        assert!(parse(&action("a\r")).is_err());
        assert!(
            matches!(parse(&action("hello")).unwrap(),Operation::Type{target,..} if target=="a")
        );
        assert!(
            matches!(parse(&json!({"tool":"desktop_click","args":{"target":"a","x":1,"y":2}})).unwrap(),Operation::Click{target,x:1,y:2} if target=="a")
        );
    }
    #[tokio::test]
    async fn agents_cannot_administer_desktop() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut cfg = crate::KernelConfig::new(home.into());
        cfg.memory_only = true;
        let kernel = crate::Kernel::boot(cfg).await.unwrap();
        let server = crate::McpServer::new(kernel.clone());
        grant_input(home);
        assert!(request(home, action("private")).is_err());
        let id = pending(home);
        for name in [
            "desktop_enable",
            "host",
            "host_decide",
            "desktop_approve",
            "approvals_decide",
        ] {
            let reply=server.handle_value(json!({"id":1,"method":"tools/call","params":{"name":name,"arguments":{"id":id,"decision":"allow","action":"desktop","power":"screenshot"}}})).await.unwrap();
            assert_eq!(reply["result"]["isError"], true);
        }
        assert_eq!(pending(home), id);
        assert_eq!(show(home).unwrap()["screenshot_until"], 0);
        assert!(server
            .invoke("desktop_type", action("private")["args"].clone())
            .await
            .is_err());
        kernel.recorder().start();
        kernel.recorder().record("desktop_type", action("private"));
        assert!(kernel.recorder().export_skill("example", None).is_err());
        #[cfg(not(any(windows, target_os = "linux")))]
        assert!(call(home, "desktop_windows", json!({}))
            .unwrap_err()
            .to_string()
            .contains("not supported yet"));
    }

    #[test]
    fn linux_targets_and_blocked_classes() {
        assert!(eligible("gedit", false, "Gedit", "Notes", false, false, true));
        assert!(eligible(
            "mousepad",
            false,
            "Mousepad",
            "Draft",
            false,
            false,
            true
        ));
        assert!(!eligible("gedit", false, "Gedit", "Notes", false, true, true));
        assert!(!eligible("gedit", false, "Gedit", "Notes", true, false, true));
        assert!(!eligible(
            "gedit",
            false,
            "Gedit",
            "OSminiAI Dashboard",
            false,
            false,
            true
        ));
        for (exe, class) in [
            ("xterm", "XTerm"),
            ("gnome-terminal-server", "Gnome-terminal"),
            ("alacritty", "Alacritty"),
            ("firefox", "Firefox"),
            ("chromium", "Chromium"),
            ("custom-app", "XTerm"),
            ("custom-app", "Firefox"),
        ] {
            assert!(
                !eligible(exe, true, class, "Window", false, false, true),
                "{exe}/{class} must not be eligible"
            );
        }
        #[cfg(target_os = "linux")]
        {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path();
            let custom = home.join("my-gui-editor");
            fs::write(&custom, []).unwrap();
            let real = custom.canonicalize().unwrap();
            host::admin(home, host::Action::DesktopAdd { path: custom }).unwrap();
            assert!(custom_allowed(&real, std::slice::from_ref(&real)));
            for blocked_name in ["xterm", "gnome-terminal", "firefox", "sudo", "pkexec", "python3"]
            {
                let p = home.join(blocked_name);
                fs::write(&p, []).unwrap();
                assert!(app(home, p.clone(), true).is_err(), "{blocked_name}");
            }
            // Power configuration works on Linux and enforces disabled lease before X11 access.
            assert!(call(home, "desktop_windows", json!({}))
                .unwrap_err()
                .to_string()
                .contains("disabled or expired"));
            assert!(call(home, "desktop_screenshot", json!({}))
                .unwrap_err()
                .to_string()
                .contains("disabled or expired"));
            assert!(call(
                home,
                "desktop_type",
                json!({"target":"a","text":"hello"})
            )
            .unwrap_err()
            .to_string()
            .contains("disabled or expired"));

            let enabled = configure(home, "screenshot").unwrap();
            assert!(enabled["screenshot_until"].as_u64().unwrap() > now());
            let enabled_in = configure(home, "input").unwrap();
            assert!(enabled_in["input_until"].as_u64().unwrap() > now());
            let disabled = configure(home, "off").unwrap();
            assert_eq!(disabled["screenshot_until"], 0);
            assert_eq!(disabled["input_until"], 0);
        }
    }

    #[test]
    fn wayland_portal_actions_enforce_identical_approval_gating() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        let portal_click = json!({
            "tool": "desktop_click",
            "args": {"target": wayland::PORTAL_TARGET_ID, "x": 120, "y": 240}
        });
        let portal_key = json!({
            "tool": "desktop_key",
            "args": {"target": wayland::PORTAL_TARGET_ID, "key": "Ctrl+A"}
        });
        let screenshot = json!({"tool": "desktop_screenshot", "args": {}});

        // Power off -> refused before any portal interaction.
        assert!(request(home, portal_click.clone())
            .unwrap_err()
            .to_string()
            .contains("disabled or expired"));
        assert!(request(home, screenshot.clone())
            .unwrap_err()
            .to_string()
            .contains("disabled or expired"));

        // Enable input power -> unapproved click creates a pending request and is refused.
        grant_input(home);
        let err_text = request(home, portal_click.clone()).unwrap_err().to_string();
        assert!(err_text.contains("human approval required (desktop-"));
        let id = pending(home);

        // Approving allows exactly one identical retry, and denies different actions.
        decide(home, &id, Mode::Allow).unwrap();
        assert!(request(home, portal_key.clone()).is_err());
        assert!(request(home, portal_click.clone()).is_ok());
        // Single-use: immediate replay is refused again.
        assert!(request(home, portal_click.clone()).is_err());

        // Power-off immediately invalidates active permits and clears pending approvals.
        let generation = locked(home, |s, _| Ok(s.generation)).unwrap();
        let permit = Permit {
            home,
            generation,
            expiry: now() + 60,
        };
        permit.run(|| Ok(())).unwrap();
        configure(home, "off").unwrap();
        assert!(permit.run(|| Ok(())).is_err());
        assert!(show(home).unwrap()["requests"].as_array().unwrap().is_empty());
    }
}

#[cfg(test)]
#[test]
fn app_discovery_file_does_not_break_desktop_state() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let discovery = r#"{"pid":1,"port":2,"url":"http://127.0.0.1:2"}"#;
    std::fs::write(home.join("desktop.json"), discovery).unwrap();
    show(home).unwrap();
    configure(home, "off").unwrap();
    assert_eq!(std::fs::read_to_string(home.join("desktop.json")).unwrap(), discovery);
}
