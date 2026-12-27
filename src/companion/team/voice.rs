//! A single worker owns playback and decoding. Frames only clone the current Arc.
use super::{Attachment, Team, MAX};
use crate::companion::{CompanionHub, RgbaImage};
use parking_lot::Mutex;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct State {
    pub(crate) current: Mutex<Option<Arc<Bubble>>>,
    epoch: AtomicU64,
    pub(crate) page: Mutex<Option<Instant>>,
}
impl State {
    pub(crate) fn stop(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.current.lock().take();
    }
}
#[derive(Debug, Default)]
pub(crate) struct Bubble {
    pub line: String,
    pub files: Vec<Attachment>,
    pub pictures: Vec<(String, Option<RgbaImage>)>,
    pub more: usize,
    pub chip: Option<String>,
}
fn summary(bot: &str, text: &str) -> String {
    let clean = text
        .split("```")
        .step_by(2)
        .collect::<Vec<_>>()
        .join(" ")
        .replace(char::is_control, " ");
    use regex_automata::meta::Regex;
    static LINKS: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)\[([^\]]+)\]\((?:[^()]|\([^()]*\))*\)|\(\s*(?:[a-z]+://|www\.)(?:[^\s()]|\([^()]*\))*\s*\)").unwrap()
    });
    let mut plain = String::new();
    let mut end = 0;
    for link in LINKS.captures_iter(&clean) {
        let span = link.get_match().unwrap();
        plain.push_str(&clean[end..span.start()]);
        if let Some(label) = link.get_group(1) {
            plain.push_str(&clean[label.range()]);
        }
        end = span.end();
    }
    plain.push_str(&clean[end..]);
    let mut line = format!("{bot} says:");
    let mut sentences = 0;
    for word in plain.split_whitespace() {
        let lower = word.to_ascii_lowercase();
        if lower.contains("://") || lower.starts_with("www.") {
            continue;
        }
        let word = word
            .strip_prefix("**")
            .and_then(|w| w.strip_suffix("**"))
            .unwrap_or(word);
        line.push(' ');
        line.push_str(word);
        if word.ends_with(['.', '!', '?', '。', '！', '？']) {
            sentences += 1;
        }
        if sentences == 2 {
            break;
        }
    }
    if line.ends_with(" says:") {
        line.push_str(" New attachment.");
    }
    line.chars().take(220).collect()
}
struct Item {
    bot: String,
    text: String,
    reply: bool,
    files: Vec<Attachment>,
}
#[derive(Default)]
struct Queue {
    seen: HashSet<String>,
    recent: HashMap<(String, String), Instant>,
    updates: HashMap<String, Instant>,
    pending: VecDeque<Item>,
}
impl Queue {
    fn push(&mut self, item: Item) {
        self.recent.retain(|_, t| t.elapsed().as_secs() < 90);
        self.updates.retain(|_, t| t.elapsed().as_secs() < 60);
        let key = (item.bot.clone(), crate::host::digest(item.text.as_bytes()));
        if self.recent.contains_key(&key) || (!item.reply && self.updates.contains_key(&item.bot)) {
            return;
        }
        self.recent.insert(key, Instant::now());
        if !item.reply {
            self.updates.insert(item.bot.clone(), Instant::now());
        }
        if self.pending.len() == 5 {
            self.pending.pop_front();
        }
        self.pending.push_back(item);
    }
    fn scan(&mut self, team: &Team, enabled: bool) {
        let guard = team.log.lock();
        let Some(log) = guard.as_ref() else { return };
        let mut keys = HashSet::new();
        for p in &log.posts {
            let key = if p.id.is_empty() {
                crate::host::digest(&serde_json::to_vec(p).unwrap())
            } else {
                p.id.clone()
            };
            if enabled && !self.seen.contains(&key) {
                self.push(Item {
                    bot: p.bot.clone(),
                    text: p.doing.clone(),
                    reply: p.reply_to.is_some(),
                    files: p.files.clone(),
                });
            }
            keys.insert(key);
        }
        for m in log.messages.iter().filter(|m| m.run.is_some()) {
            for (i, text) in m.replies.iter().enumerate() {
                let key = format!("{}:{i}", m.id);
                if enabled && !self.seen.contains(&key) {
                    self.push(Item {
                        bot: m.bot.clone(),
                        text: text.clone(),
                        reply: true,
                        files: vec![],
                    });
                }
                keys.insert(key);
            }
        }
        self.seen = keys;
    }
}

pub(crate) fn watch(hub: CompanionHub) -> std::thread::JoinHandle<()> {
    let mut queue = Queue::default();
    let mut changed = hub.team().changed.subscribe();
    queue.scan(hub.team(), false);
    std::thread::spawn(move || {
        let team = hub.team();
        let state = &team.voice;
        let mut epoch = 0;
        let mut audio = Playback::default();
        let mut until = Instant::now();
        let mut bot = String::new();

        while !hub.shutdown_requested() {
            std::thread::sleep(Duration::from_millis(125));
            let next = state.epoch.load(Ordering::SeqCst);
            let prefs = hub.prefs();
            let enabled = prefs.talking_summary
                && (hub.desktop_available()
                    || state
                        .page
                        .lock()
                        .is_some_and(|t| t.elapsed().as_secs() < 10)
                    || std::env::var("OSMINIAI_TTS").as_deref() == Ok("log"));
            if !enabled || next != epoch {
                epoch = next;
                queue.pending.clear();
                audio.stop();
                state.current.lock().take();
                until = Instant::now();
            }
            team.refresh();
            if changed.has_changed().unwrap_or(false) {
                changed.borrow_and_update();
                queue.scan(team, enabled);
            }
            let priority = hub.snapshot_status().last_event.starts_with("Approve?")
                || hub.update_message().is_some();
            if priority || !prefs.speak_team_replies || prefs.muted_agents.contains(&bot) {
                audio.stop();
            }
            if audio.busy() || Instant::now() < until {
                continue;
            }
            state.current.lock().take();
            if priority || !enabled {
                continue;
            }
            if let Some(item) = queue.pending.pop_front() {
                bot = item.bot;
                let line = summary(&bot, &item.text);
                let images: Vec<_> = item.files.iter().filter(|f| f.image).collect();
                let more = images.len().saturating_sub(2);
                let pictures = images
                    .into_iter()
                    .take(2)
                    .map(|f| (f.id.clone(), thumbnail(&team.dir(), &f.id)))
                    .collect();
                let chip = item.files.iter().find(|f| !f.image).map(|f| f.name.clone());
                let prefs = hub.prefs();
                if epoch != state.epoch.load(Ordering::SeqCst) || !prefs.talking_summary {
                    continue;
                }
                until = Instant::now()
                    + Duration::from_secs((line.chars().count() as u64 / 17).clamp(4, 12));
                if prefs.speak_team_replies && !prefs.muted_agents.contains(&bot) {
                    audio.start(&team.dir(), &line);
                }
                *state.current.lock() = Some(Arc::new(Bubble {
                    line,
                    files: item.files,
                    pictures,
                    more,
                    chip,
                }));
            }
        }
    })
}
#[cfg(any(windows, test))]
const WINDOWS_SPEECH: &str = r#"[Console]::InputEncoding=[Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Speech
$s=New-Object System.Speech.Synthesis.SpeechSynthesizer
$s.SelectVoiceByHints([System.Speech.Synthesis.VoiceGender]::Female)
$s.Speak([Console]::In.ReadToEnd())"#;

#[derive(Default)]
struct Playback(Option<(Child, Instant)>);
impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}
impl Playback {
    fn stop(&mut self) {
        if let Some((mut child, _)) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    fn busy(&mut self) -> bool {
        if let Some((child, start)) = &mut self.0 {
            if start.elapsed().as_secs() < 35 && matches!(child.try_wait(), Ok(None)) {
                return true;
            }
            self.stop();
        }
        false
    }
    fn start(&mut self, dir: &Path, line: &str) {
        let log = dir.join("speech.log");
        if std::fs::metadata(&log).is_ok_and(|m| m.len() > 256 * 1024) {
            let _ = std::fs::remove_file(&log);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
        {
            let _ = writeln!(f, "{line}");
        }
        if cfg!(test) || matches!(std::env::var("OSMINIAI_TTS").as_deref(), Ok("off" | "log")) {
            return;
        }
        #[cfg(windows)]
        let commands = {
            use std::os::windows::process::CommandExt;
            let mut c = Command::new("powershell.exe");
            c.creation_flags(0x08000000).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                WINDOWS_SPEECH,
            ]);
            vec![c]
        };
        #[cfg(target_os = "macos")]
        let commands = vec![Command::new("say")];
        #[cfg(not(any(windows, target_os = "macos")))]
        let commands = ["espeak-ng", "espeak", "spd-say"].map(|program| {
            let mut cmd = Command::new(program);
            if program == "spd-say" {
                cmd.args(["--wait", "--pipe-mode"]);
            } else {
                cmd.arg("--stdin");
            }
            cmd
        });
        for mut cmd in commands {
            if let Ok(mut child) = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = writeln!(stdin, "{line}");
                }
                self.0 = Some((child, Instant::now()));
                break;
            }
        }
    }
}
fn fit(w: u32, h: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 || w.max(h) > 8192 || w * h > 12_000_000 {
        return None;
    }
    let ratio = (96.0 / w as f32).min(66.0 / h as f32);
    Some((
        ((w as f32 * ratio).round() as u32).max(1),
        ((h as f32 * ratio).round() as u32).max(1),
    ))
}
fn thumbnail(dir: &Path, id: &str) -> Option<RgbaImage> {
    if uuid::Uuid::parse_str(id).is_err() {
        return None;
    }
    let path = dir.join(id);
    let mut bytes = vec![];
    std::fs::File::open(&path)
        .ok()?
        .take(MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX {
        return None;
    }
    match super::image(&bytes)? {
        "image/png" if bytes.get(8..16) == Some(b"\x00\x00\x00\x0dIHDR") => {
            let (w, h) = fit(
                u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?),
                u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?),
            )?;
            Some(crate::companion::compositor::scale_rgba(
                &crate::companion::decode_png(&bytes).ok()?,
                w,
                h,
            ))
        }
        #[cfg(windows)]
        "image/jpeg" | "image/gif" | "image/webp" => windows_picture(&path),
        _ => None,
    }
}
#[cfg(windows)]
fn windows_picture(path: &Path) -> Option<RgbaImage> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Graphics::GdiPlus::*;
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let mut token = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            SuppressExternalCodecs: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
        };
        if GdiplusStartup(&mut token, &input, std::ptr::null_mut()) != 0 {
            return None;
        }
        let mut bitmap = std::ptr::null_mut();
        let result = (|| {
            if GdipCreateBitmapFromFile(name.as_ptr(), &mut bitmap) != 0 {
                return None;
            }
            let (mut width, mut height) = (0, 0);
            GdipGetImageWidth(bitmap.cast(), &mut width);
            GdipGetImageHeight(bitmap.cast(), &mut height);
            let (w, h) = fit(width, height)?;
            let mut out = RgbaImage::new(w, h);
            for (i, pixel) in out.pixels.chunks_exact_mut(4).enumerate() {
                let mut color = 0;
                if GdipBitmapGetPixel(
                    bitmap,
                    ((i as u32 % w) * width / w) as i32,
                    ((i as u32 / w) * height / h) as i32,
                    &mut color,
                ) != 0
                {
                    return None;
                }
                let [a, r, g, b] = color.to_be_bytes();
                pixel.copy_from_slice(&[r, g, b, a]);
            }
            Some(out)
        })();
        if !bitmap.is_null() {
            GdipDisposeImage(bitmap.cast());
        }
        GdiplusShutdown(token);
        result
    }
}
#[test]
fn windows_selects_female_voice_before_speaking() {
    let select = WINDOWS_SPEECH
        .find("$s.SelectVoiceByHints([System.Speech.Synthesis.VoiceGender]::Female)")
        .unwrap();
    assert!(select < WINDOWS_SPEECH.find("$s.Speak(").unwrap());
}

#[test]
fn punctuation_and_links() {
    assert_eq!(
        summary("A", "[label](url) (https://example.org/a(b))"),
        "A says: label"
    );
    assert_eq!(summary("A", "Click me (Mini)"), "A says: Click me (Mini)");
    assert_eq!(
        summary("A", "[x] <y> | + - #1!"),
        "A says: [x] <y> | + - #1!"
    );
    assert_eq!(
        summary(
            "A",
            "See [my page](https://example.org)! ( www.example.org ) https://example.org"
        ),
        "A says: See my page!"
    );
}

#[test]
fn short_and_bounded() {
    assert_eq!(
        summary(
            "A",
            "**Done** [here](https://example.org) ```secret``` now. Good! Third."
        ),
        "A says: Done here now. Good!"
    );
    assert_eq!(summary("A", &"猫".repeat(300)).chars().count(), 220);
    assert!(fit(8000, 8000).is_none());
    assert_eq!(fit(400, 200), Some((96, 48)));
}

#[test]
fn history_is_silent_and_shared_writes_are_seen() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Team::new(dir.path().into());
    let post = |text: &str| {
        writer
            .add(super::Post {
                bot: "Helper".into(),
                doing: text.into(),
                files: vec![],
                links: vec![],
                usage: None,
                using_osminiai: None,
                reply_to: None,
            })
            .unwrap()
    };
    post("History");
    let reader = Team::new(dir.path().into());
    let mut q = Queue::default();
    q.scan(&reader, false);
    post("New");
    post("Too soon");
    reader.refresh();
    q.scan(&reader, true);
    q.scan(&reader, true);
    assert_eq!(q.pending.len(), 1);
    assert_eq!(q.pending[0].text, "New");
    for i in [0, 1, 2, 3, 4, 5, 5] {
        q.push(Item {
            bot: "Helper".into(),
            text: i.to_string(),
            files: vec![],
            reply: true,
        });
    }
    assert_eq!(q.pending.len(), 5);
    assert_eq!(q.pending[0].text, "1");
}

#[test]
fn muting_preserves_the_bubble_until_summaries_are_disabled() {
    check_bubble(true);
    check_bubble(false);
}

#[cfg(test)]
fn check_bubble(speak: bool) {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _rx) = CompanionHub::new(dir.path().into(), true);
    hub.set_speak_team_replies(speak);
    let worker = watch(hub.clone());
    hub.team()
        .add(super::Post {
            bot: "Bee".into(),
            doing: "Ready!".into(),
            files: vec![],
            links: vec![],
            usage: None,
            using_osminiai: None,
            reply_to: None,
        })
        .unwrap();
    for _ in 0..50 {
        if hub.snapshot_status().announcement.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let bubble = hub.team().voice.current.lock().clone().unwrap();
    hub.set_speak_team_replies(false);
    std::thread::sleep(Duration::from_millis(300));
    assert!(Arc::ptr_eq(
        &bubble,
        hub.team().voice.current.lock().as_ref().unwrap()
    ));
    assert!(!crate::companion::CompanionPrefs::load(dir.path()).speak_team_replies);
    let before = hub.snapshot_status();
    hub.set_talking_summary(false);
    hub.request_shutdown();
    worker.join().unwrap();
    assert_eq!(before.speech_text, "Bee says: Ready!");
    assert!(hub.snapshot_status().announcement.is_none());
    assert_eq!(dir.path().join("team/speech.log").exists(), speak);
}

#[cfg(windows)]
#[test]
fn windows_decodes_jpeg_and_gif() {
    use base64::Engine;
    let dir = tempfile::tempdir().unwrap();
    for data in [
        "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/2wBDAQkJCQwLDBgNDRgyIRwhMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjL/wAARCAAUACgDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDkKKKK8U/TAooooAKKKKACiiigAooooAKKKKAP/9k=",
        "R0lGODdhKAAUAIEAAB7IHgAAAAAAAAAAACwAAAAAKAAUAEAIMAABCBxIsKDBgwgTKlzIsKHDhxAjSpxIsaLFixgzatzIsaPHjyBDihxJsqTJkxQDAgA7",
    ] {
        let id = uuid::Uuid::new_v4().to_string();
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
        std::fs::write(dir.path().join(&id), bytes).unwrap();
        let picture = thumbnail(dir.path(), &id).expect("decoded picture");
        assert_eq!((picture.width, picture.height), (96, 48));
    }
}
