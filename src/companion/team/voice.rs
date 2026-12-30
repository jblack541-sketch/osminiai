//! The watch loop owns playback. A separate worker prepares the model and
//! synthesizes audio so that mute never waits for inference or downloads.
mod download;
pub(crate) use download::auto_runtime_supported;
pub fn runtime_library_path(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    download::runtime_library_path(dir)
}
pub fn setup(dir: &std::path::Path) -> crate::Result<()> {
    download::prepare(dir, || true, |_| {})
        .map(drop)
        .map_err(crate::OsMiniError::msg)
}
pub fn synthesize_from_dir(dir: &std::path::Path, text: &str) -> crate::Result<Vec<u8>> {
    let mut engine = download::prepare(dir, || false, |_| {}).map_err(crate::OsMiniError::msg)?;
    engine
        .synth(text)
        .ok_or_else(|| crate::OsMiniError::msg(NO_AUDIO))
}
mod kokoro;
use super::{Attachment, Team, MAX};
use crate::companion::{hub::VoiceEngine, CompanionPrefs};
use crate::companion::{CompanionHub, RgbaImage};
use parking_lot::Mutex;
use std::sync::{atomic::AtomicBool, mpsc};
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
    availability: Mutex<Availability>,
    standalone: Mutex<Standalone>,
    fallback: Mutex<Option<&'static str>>,
    pub(crate) playing: AtomicBool,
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
fn full_text(bot: &str, text: &str) -> String {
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
    let prefix_len = line.len();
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
    }
    if line.len() == prefix_len {
        line.push_str(" New attachment.");
    }
    const LIMIT: usize = 4000;
    const END: &str = " …full message in Team";
    if line.chars().count() > LIMIT {
        let (boundary, next) = line
            .char_indices()
            .nth(LIMIT - END.chars().count())
            .unwrap();
        // Keep a Unicode-safe prefix if a single word fills the entire budget.
        let cut = line[..boundary + next.len_utf8()]
            .rfind(' ')
            .filter(|&i| i > prefix_len)
            .unwrap_or(boundary);
        line.truncate(cut);
        line.push_str(END);
    }
    line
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
        let mut worker = Worker::default();
        let mut engine = hub.prefs().voice_engine;
        let mut until = Instant::now();
        let mut reading_time = Duration::ZERO;
        let mut bot = String::new();

        while !hub.shutdown_requested() {
            std::thread::sleep(Duration::from_millis(60));
            let next = state.epoch.load(Ordering::SeqCst);
            let prefs = hub.prefs();
            worker.prepare(&hub, &prefs);
            if engine != prefs.voice_engine {
                audio.stop();
                engine = prefs.voice_engine;
            }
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
            let waiting = audio.pending.is_some();
            let busy = audio.busy(team);
            if waiting && busy && audio.pending.is_none() {
                until = Instant::now() + reading_time;
            }
            state
                .playing
                .store(busy && audio.pending.is_none(), Ordering::Relaxed);
            if busy || Instant::now() < until {
                continue;
            }
            state.current.lock().take();
            if priority || !enabled {
                continue;
            }
            if let Some(item) = queue.pending.pop_front() {
                bot = item.bot;
                let line = full_text(&bot, &item.text);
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
                reading_time =
                    Duration::from_secs((line.chars().count() as u64).div_ceil(15).clamp(4, 300));
                until = Instant::now() + reading_time;
                if prefs.speak_team_replies && !prefs.muted_agents.contains(&bot) {
                    audio.start(team, &line, &worker, prefs.voice_engine);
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
try { $s.SelectVoice('Microsoft Zira Desktop') } catch {}
$s.Speak([Console]::In.ReadToEnd())"#;

#[derive(Default)]
enum Availability {
    #[default]
    Idle,
    Preparing(String),
    Ready(std::sync::Weak<mpsc::Sender<Request>>),
    Failed(&'static str),
}

const SYSTEM: &str = if cfg!(windows) {
    "Windows voice"
} else {
    "system voice"
};
impl State {
    pub(crate) fn status(&self, prefs: &CompanionPrefs) -> String {
        if prefs.voice_engine == VoiceEngine::Windows {
            return format!("Using {SYSTEM}");
        }
        match &*self.availability.lock() {
            Availability::Preparing(s) => s.clone(),
            Availability::Ready(_) => match *self.fallback.lock() {
                Some(reason) => format!("Using {SYSTEM}: {reason}"),
                None => "Mini voice ready".into(),
            },
            Availability::Failed(reason) => format!("Using {SYSTEM}: {reason}"),
            Availability::Idle if !prefs.speak_team_replies || !prefs.talking_summary => {
                "Speech off".into()
            }
            Availability::Idle => format!("Using {SYSTEM}"),
        }
    }
}

fn wants_mini(p: &CompanionPrefs) -> bool {
    p.speak_team_replies && p.talking_summary && p.voice_engine == VoiceEngine::Mini
}
fn log_synth() -> bool {
    std::env::var("OSMINIAI_TTS").as_deref() == Ok("log")
        && std::env::var("OSMINIAI_TTS_SYNTH").as_deref() == Ok("1")
}
struct Request {
    line: String,
    reply: mpsc::Sender<Option<Vec<u8>>>,
}
#[derive(Default)]
struct Worker {
    sender: Option<Arc<mpsc::Sender<Request>>>,
    started: Option<Instant>,
}
impl Worker {
    fn prepare(&mut self, hub: &CompanionHub, prefs: &CompanionPrefs) {
        let mode = std::env::var("OSMINIAI_TTS").unwrap_or_default();
        if !wants_mini(prefs) {
            self.started = None;
            return;
        }
        let dir = hub.team().home.join("models/kokoro");
        if mode == "off"
            || (mode == "log" && !log_synth())
            || (cfg!(test) && !log_synth())
            || (!download::auto_runtime_supported()
                && download::runtime_library_path(&dir).is_none())
        {
            return;
        }
        let state = hub.team().voice.clone();
        if self.sender.is_some()
            && (!matches!(*state.availability.lock(), Availability::Failed(_))
                || self
                    .started
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(300)))
        {
            return;
        }
        self.started = Some(Instant::now());
        let (tx, rx) = mpsc::channel::<Request>();
        let tx = Arc::new(tx);
        let sender = Arc::downgrade(&tx);
        self.sender = Some(tx);
        *state.availability.lock() = Availability::Preparing("Checking Mini's voice…".into());
        let hub = hub.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // Preparing prevents new standalone loads. Wait for any in-flight
                // phone synthesis and take ownership of its engine if present.
                let cached = state.standalone.lock().engine.take();
                let mut engine = match cached {
                    Some(engine) => engine,
                    None => download::prepare(
                        &dir,
                        || {
                            download::auto_runtime_supported()
                                && !cfg!(test)
                                && mode != "log"
                                && !hub.shutdown_requested()
                                && wants_mini(&hub.prefs())
                        },
                        |s| *state.availability.lock() = Availability::Preparing(s),
                    )?,
                };
                *state.fallback.lock() = None;
                *state.availability.lock() = Availability::Ready(sender);
                for request in rx {
                    let audio = engine.synth(&request.line);
                    if audio.is_none() {
                        tts_error(&hub.team().dir(), NO_AUDIO);
                    }
                    let _ = request.reply.send(audio);
                }
                Ok::<_, &'static str>(())
            }));
            let dir = hub.team().dir();
            *state.availability.lock() = match result {
                Ok(Ok(())) => Availability::Idle,
                Ok(Err(reason)) => {
                    tts_error(&dir, reason);
                    Availability::Failed(reason)
                }
                Err(payload) => Availability::Failed(log_panic(&dir, payload)),
            };
        });
    }
    fn request(
        &self,
        state: &State,
        line: &str,
    ) -> Result<mpsc::Receiver<Option<Vec<u8>>>, &'static str> {
        match &*state.availability.lock() {
            Availability::Ready(_) => {}
            Availability::Preparing(_) if log_synth() => {}
            Availability::Preparing(_) => return Err("preparing"),
            Availability::Failed(reason) => return Err(reason),
            Availability::Idle => return Err("unavailable"),
        }
        let (reply, rx) = mpsc::channel();
        self.sender
            .as_ref()
            .ok_or("offline")?
            .send(Request {
                line: line.into(),
                reply,
            })
            .map_err(|_| "offline")?;
        Ok(rx)
    }
}

#[derive(Default)]
struct Standalone {
    engine: Option<kokoro::Engine>,
    failed: Option<(Instant, &'static str)>,
}
const UNAVAILABLE: &str = "Mini voice model not available on PC";
const NO_AUDIO: &str = "Mini voice could not synthesize this text";

fn tts_error(dir: &Path, reason: &str) {
    let reason = match reason {
        "system default" => "OSMINIAI_ORT_DYLIB is unset",
        UNAVAILABLE => "Mini voice disabled or unavailable",
        other => other,
    };
    let _ = std::fs::create_dir_all(dir);
    log(dir, "voice.log", &format!("tts error: {reason}"));
}

fn log_panic(dir: &Path, payload: Box<dyn std::any::Any + Send>) -> &'static str {
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("non-string payload");
    tts_error(dir, &format!("panic: {message}"));
    "Mini voice engine panicked"
}

fn synthesize_blocking(
    state: &State,
    model: &Path,
    dir: &Path,
    text: &str,
) -> Result<Vec<u8>, &'static str> {
    // Lock before checking availability so a starting worker cannot miss
    // an engine being loaded here. Never hold this lock waiting for a reply.
    let mut slot = state.standalone.lock();
    let worker = match &*state.availability.lock() {
        Availability::Ready(sender) => Some(sender.upgrade().ok_or("Mini voice worker offline")?),
        Availability::Preparing(_) => return Err("Mini voice is preparing"),
        _ => None,
    };
    if let Some(sender) = worker {
        drop(slot);
        let (reply, rx) = mpsc::channel();
        sender
            .send(Request {
                line: text.into(),
                reply,
            })
            .map_err(|_| "Mini voice worker offline")?;
        return rx
            .recv_timeout(Duration::from_secs(60))
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => "Mini voice synthesis timed out",
                mpsc::RecvTimeoutError::Disconnected => "Mini voice worker stopped",
            })?
            .ok_or(NO_AUDIO);
    }
    if std::env::var("OSMINIAI_TTS").as_deref() == Ok("off") {
        return Err(UNAVAILABLE);
    }
    if let Some((when, reason)) = slot.failed {
        if when.elapsed() < Duration::from_secs(60) {
            return Err(reason);
        }
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if slot.engine.is_none() {
            // Phone requests never initiate downloads.
            slot.engine = Some(download::prepare(model, || false, |_| {})?);
        }
        slot.engine
            .as_mut()
            .ok_or(UNAVAILABLE)?
            .synth(text)
            .ok_or(NO_AUDIO)
    }))
    .unwrap_or_else(|payload| {
        slot.engine = None;
        Err(log_panic(dir, payload))
    });
    if let Err(reason) = &result {
        if slot.engine.is_none() {
            slot.failed = Some((Instant::now(), reason));
        }
    }
    result
}

pub(crate) async fn synthesize_wav(hub: &CompanionHub, text: &str) -> Result<Vec<u8>, String> {
    let model = hub.team().home.join("models/kokoro");
    let dir = hub.team().dir();
    let state = hub.team().voice.clone();
    let text = text.to_owned();
    let log_dir = dir.clone();
    tokio::task::spawn_blocking(move || synthesize_blocking(&state, &model, &log_dir, &text))
        .await
        .unwrap_or_else(|err| {
            Err(if err.is_panic() {
                log_panic(&dir, err.into_panic())
            } else {
                "Mini voice task cancelled"
            })
        })
        .map_err(|reason| {
            tts_error(&dir, reason);
            match reason {
                "voice files missing or invalid" | "system default" => UNAVAILABLE.into(),
                _ => reason.into(),
            }
        })
}

#[test]
fn phone_uses_ready_worker() {
    let state = State::default();
    let (tx, rx) = mpsc::channel::<Request>();
    let tx = Arc::new(tx);
    *state.availability.lock() = Availability::Ready(Arc::downgrade(&tx));
    let worker = std::thread::spawn(move || {
        let req = rx.recv().unwrap();
        assert_eq!(req.line, "hello");
        req.reply.send(Some(b"RIFF".to_vec())).unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        synthesize_blocking(&state, dir.path(), dir.path(), "hello").unwrap(),
        b"RIFF"
    );
    worker.join().unwrap();
}

#[test]
fn panic_details_stay_in_voice_log() {
    let dir = tempfile::tempdir().unwrap();
    let public = log_panic(
        dir.path(),
        Box::new(String::from("session initialization failed")),
    );
    assert!(!public.contains("session initialization failed"));
    assert!(std::fs::read_to_string(dir.path().join("voice.log"))
        .unwrap()
        .contains("tts error: panic: session initialization failed"));
}

fn log(dir: &Path, name: &str, message: &str) {
    let path = dir.join(name);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{message}");
    }
}

struct Pending {
    line: String,
    rx: mpsc::Receiver<Option<Vec<u8>>>,
}
#[derive(Default)]
struct Playback {
    child: Option<(Child, Instant)>,
    pending: Option<Pending>,
    #[cfg(windows)]
    sound: Option<(Vec<u8>, Instant)>,
}
impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}
impl Playback {
    fn stop(&mut self) {
        // Dropping this receiver discards a late result, even after unmuting.
        self.pending = None;
        #[cfg(windows)]
        if self.sound.is_some() {
            unsafe {
                windows_sys::Win32::Media::Audio::PlaySoundW(
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                );
            }
            self.sound = None;
        }
        if let Some((mut child, _)) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    fn busy(&mut self, team: &Team) -> bool {
        if let Some(job) = self.pending.take() {
            match job.rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    self.pending = Some(job);
                    return true;
                }
                result => {
                    let reason = match result {
                        Ok(Some(wav)) => {
                            if log_synth() || self.play(wav) {
                                None
                            } else {
                                Some("playback failed")
                            }
                        }
                        _ => Some("synthesis failed"),
                    };
                    *team.voice.fallback.lock() = reason;
                    if let Some(reason) = reason {
                        self.system(&team.dir(), &job.line, reason)
                    } else {
                        log(
                            &team.dir(),
                            "voice.log",
                            &format!("engine=kokoro line={}", job.line),
                        )
                    }
                }
            }
        }
        #[cfg(windows)]
        if let Some((_, end)) = &self.sound {
            if Instant::now() < *end {
                return true;
            }
            self.stop();
        }
        if let Some((child, deadline)) = &mut self.child {
            if Instant::now() < *deadline && matches!(child.try_wait(), Ok(None)) {
                return true;
            }
            self.stop();
        }
        false
    }
    #[cfg(windows)]
    fn play(&mut self, wav: Vec<u8>) -> bool {
        use windows_sys::Win32::Media::Audio::*;
        // PlaySound borrows the heap allocation until stop(), including on drop.
        if unsafe {
            PlaySoundW(
                wav.as_ptr().cast(),
                std::ptr::null_mut(),
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            )
        } == 0
        {
            return false;
        }
        let duration = Duration::from_secs_f64((wav.len() - 44) as f64 / 48000.);
        self.sound = Some((wav, Instant::now() + duration + Duration::from_millis(100)));
        true
    }
    #[cfg(not(windows))]
    fn play(&mut self, wav: Vec<u8>) -> bool {
        use std::io::Seek;
        let Ok(mut file) = tempfile::tempfile() else {
            return false;
        };
        if file.write_all(&wav).and_then(|_| file.rewind()).is_err() {
            return false;
        }
        if let Ok(child) = Command::new("aplay")
            .stdin(file)
            .stderr(Stdio::null())
            .spawn()
        {
            let duration = Duration::from_secs_f64((wav.len() - 44) as f64 / 48000.);
            self.child = Some((child, Instant::now() + duration + Duration::from_secs(10)));
            return true;
        }
        false
    }
    fn start(&mut self, team: &Team, line: &str, worker: &Worker, engine: VoiceEngine) {
        let dir = team.dir();
        log(&dir, "speech.log", line);
        let reason = if engine == VoiceEngine::Mini {
            match worker.request(&team.voice, line) {
                Ok(rx) => {
                    self.pending = Some(Pending {
                        line: line.into(),
                        rx,
                    });
                    return;
                }
                Err(reason) => reason,
            }
        } else {
            "selected"
        };
        self.system(&dir, line, reason);
    }
    fn system(&mut self, dir: &Path, line: &str, reason: &str) {
        let engine = if cfg!(windows) { "windows" } else { "system" };
        log(
            dir,
            "voice.log",
            &format!("engine={engine} reason={reason}"),
        );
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
                    // A UTF-8 reply can exceed the pipe buffer. Keep mute responsive.
                    let line = line.to_owned();
                    std::thread::spawn(move || {
                        let _ = writeln!(stdin, "{line}");
                    });
                }
                let timeout = Duration::from_secs(35 + line.chars().count() as u64 / 5);
                self.child = Some((child, Instant::now() + timeout));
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
        full_text("A", "[label](url) (https://example.org/a(b))"),
        "A says: label"
    );
    assert_eq!(full_text("A", "Click me (Mini)"), "A says: Click me (Mini)");
    assert_eq!(
        full_text("A", "[x] <y> | + - #1!"),
        "A says: [x] <y> | + - #1!"
    );
    assert_eq!(
        full_text(
            "A",
            "See [my page](https://example.org)! ( www.example.org ) https://example.org"
        ),
        "A says: See my page!"
    );
}

#[test]
fn unicode_reply_limit() {
    let exact = "猫".repeat(3992);
    assert_eq!(full_text("A", &exact), format!("A says: {exact}"));
    let words = "猫猫猫 ".repeat(1100);
    let capped = full_text("A", &words);
    assert!((3997..=4000).contains(&capped.chars().count()));
    assert!(capped.ends_with(" 猫猫猫 …full message in Team"));
}

#[test]
fn full_reply_and_cleanup() {
    assert_eq!(
        full_text(
            "A",
            "**Done** [here](https://example.org) ```secret``` now. Good! Third."
        ),
        "A says: Done here now. Good! Third."
    );
    assert_eq!(
        full_text("A", "```code``` www.test.org"),
        "A says: New attachment."
    );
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
                dedupe_key: None,
                bot: "Helper".into(),
                doing: text.into(),
                files: vec![],
                links: vec![],
                usage: None,
                using_osminiai: None,
                reply_to: None,
                ..Default::default()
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
            dedupe_key: None,
            bot: "Bee".into(),
            doing: "Ready!".into(),
            files: vec![],
            links: vec![],
            usage: None,
            using_osminiai: None,
            reply_to: None,
            ..Default::default()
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

#[test]
fn fallback_and_cancel_pending() {
    let state = State::default();
    let worker = Worker::default();
    *state.availability.lock() = Availability::Failed("runtime missing");
    assert_eq!(
        worker.request(&state, "test").unwrap_err(),
        "runtime missing"
    );
    assert!(state
        .status(&CompanionPrefs::default())
        .contains("runtime missing"));
    let (tx, rx) = mpsc::channel();
    let mut audio = Playback::default();
    audio.pending = Some(Pending {
        line: "test".into(),
        rx,
    });
    audio.stop();
    assert!(tx.send(Some(vec![])).is_err());
}
