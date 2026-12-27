use super::{
    parse::{self, Kind, Throttle, Update},
    CompanionHub,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
const GAP: Duration = Duration::from_secs(12);
fn millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
pub struct Event {
    pub agent: &'static str,
    pub folder: String,
    pub state: &'static str,
    pub field: &'static str,
    pub text: String,
}
struct Session {
    id: String,
    agent: &'static str,
    folder: String,
    on: bool,
    seen: bool,
    offset: u64,
    partial: Vec<u8>,
    since: i64,
    throttle: Throttle,
    completed: bool,
    fallback: Option<Update>,
}
impl Session {
    fn event(&self, state: &'static str, field: &'static str, text: String) -> Event {
        Event {
            agent: self.agent,
            folder: self.folder.clone(),
            state,
            field,
            text,
        }
    }
    fn reset(&mut self, on: bool, path: &Path) {
        self.on = on;
        self.offset = path.metadata().map_or(0, |m| m.len());
        self.partial.clear();
        self.since = millis();
        self.throttle = Throttle::default();
        self.fallback = None;
    }
    fn accept(&mut self, v: &Value) {
        let p = &v["payload"];
        let u = match self.agent {
            "Claude" if v["type"] == "assistant" => parse::line(&v.to_string()),
            "Grok" if v["type"] == "assistant" => message("text", &v["content"]),
            "Qwen" if matches!(v["type"].as_str(), Some("assistant" | "qwen" | "gemini")) => {
                message("text", &v["content"]).or_else(|| message("text", &v["text"]))
            }
            "Gemini" if v["type"] == "gemini" => {
                message("text", &v["content"]).or_else(|| message("text", &v["text"]))
            }
            "OpenCode" if v["type"] == "text" || v["type"] == "reasoning" => {
                parse::line(&v.to_string())
            }
            "Codex"
                if v["type"] == "response_item" && p["role"] == "assistant" && !self.completed =>
            {
                self.fallback = p["content"].as_array().and_then(|a| {
                    a.iter()
                        .rev()
                        .filter(|x| x["type"] == "output_text")
                        .find_map(|x| message("text", &x["text"]))
                });
                None
            }
            "Codex" if v["type"] == "event_msg" => {
                let i = &p["item"];
                match p["type"].as_str().unwrap_or_default() {
                    "task_started" => {
                        self.completed = false;
                        self.fallback = None;
                        None
                    }
                    "task_complete" => self.fallback.take().or_else(|| {
                        if self.completed {
                            None
                        } else {
                            parse::line(&p.to_string())
                        }
                    }),
                    "agent_message" => {
                        self.completed = true;
                        self.fallback = None;
                        message("text", &p["message"]).or_else(|| message("text", &p["text"]))
                    }
                    "agent_reasoning" | "plan_update" | "todo_list" => parse::line(&p.to_string()),
                    "item_completed" => match i["type"].as_str().unwrap_or_default() {
                        "AgentMessage" => {
                            self.completed = true;
                            self.fallback = None;
                            message("text", &i["content"])
                        }
                        "Reasoning" => message("reasoning", &i["summary_text"]),
                        "Plan" | "TodoList" => {
                            let mut plan = i.clone();
                            plan["type"] = json!("plan_update");
                            parse::line(&plan.to_string()).or_else(|| message("text", &i["text"]))
                        }
                        _ => parse::line(&p.to_string()),
                    },
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(u) = u {
            self.throttle.pending.offer(u)
        }
    }
    fn tail(&mut self, path: &Path) -> std::io::Result<()> {
        let mut f = fs::File::open(path)?;
        if f.metadata()?.len() < self.offset {
            self.offset = 0;
            self.partial.clear()
        }
        f.seek(SeekFrom::Start(self.offset))?;
        let mut buf = Vec::new();
        f.take(2 * 1024 * 1024).read_to_end(&mut buf)?;
        self.offset += buf.len() as u64;
        if buf.is_empty() {
            if let Some(u) = self.fallback.take() {
                self.throttle.pending.offer(u)
            }
        }
        for part in buf.split_inclusive(|c| *c == 10) {
            if self.partial.len() < 2097152 {
                self.partial.extend_from_slice(part)
            }
            if part.ends_with(b"\n") {
                if let Ok(v) = serde_json::from_slice::<Value>(&self.partial) {
                    self.accept(&v)
                }
                self.partial.clear();
            }
        }
        Ok(())
    }
}
fn message(kind: &str, v: &Value) -> Option<Update> {
    let text = if let Some(a) = v.as_array() {
        a.iter()
            .filter_map(|b| b.as_str().or_else(|| b["text"].as_str()))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        v.as_str()?.into()
    };
    parse::line(&json!({"type":kind,"text":text}).to_string())
}
#[derive(Default)]
pub struct Scanner {
    sweep: usize,
    live: BTreeMap<(PathBuf, String), Session>,
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn entries(p: impl AsRef<Path>) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| !t.is_symlink()))
        .map(|e| e.path())
}
fn folder(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn recent(p: &Path) -> bool {
    p.metadata()
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().unwrap_or_default().as_secs() < 120)
}
impl Scanner {
    pub fn active(&self) -> impl Iterator<Item = (&str, &str)> {
        self.live
            .values()
            .filter(|s| s.on)
            .map(|s| (s.agent, s.folder.as_str()))
    }

    pub(super) fn rows(&self) -> Vec<Value> {
        self.live
            .values()
            .map(|s| json!({"id":s.id,"agent":s.agent,"folder":s.folder,"on":s.on}))
            .collect()
    }
    pub(super) fn toggle(&mut self, id: &str, on: bool) {
        for ((path, _), s) in &mut self.live {
            if s.id == id && s.on != on {
                s.reset(on, path)
            }
        }
    }
    fn session(
        &mut self,
        path: &Path,
        key: String,
        agent: &'static str,
        folder: String,
        auto: bool,
        events: &mut Vec<Event>,
    ) -> &mut Session {
        let s = self.live.entry((path.into(), key)).or_insert_with(|| {
            let mut s = Session {
                id: uuid::Uuid::new_v4().to_string(),
                agent,
                folder,
                on: false,
                seen: true,
                offset: 0,
                partial: vec![],
                since: 0,
                throttle: Throttle::default(),
                completed: false,
                fallback: None,
            };
            s.reset(auto, path);
            if auto {
                events.push(s.event("started", "message", String::new()))
            }
            s
        });
        s.seen = true;
        s
    }
    fn file(
        &mut self,
        path: PathBuf,
        agent: &'static str,
        dir: &Path,
        auto: bool,
        events: &mut Vec<Event>,
    ) {
        if path.extension().is_none_or(|e| e != "jsonl") || !recent(&path) {
            return;
        }
        let key = (path.clone(), String::new());
        if !self.live.contains_key(&key) {
            let mut name = folder(dir);
            if let Some(f) = (agent != "Grok")
                .then(|| fs::File::open(&path).ok())
                .flatten()
            {
                let mut buf = Vec::new();
                let _ = f.take(65536).read_to_end(&mut buf);
                for line in buf.split(|b| *b == 10) {
                    if let Ok(v) = serde_json::from_slice::<Value>(line) {
                        if let Some(cwd) =
                            v["cwd"].as_str().or_else(|| v["payload"]["cwd"].as_str())
                        {
                            name = folder(Path::new(cwd));
                            break;
                        }
                    }
                }
            }
            self.session(&path, String::new(), agent, name, auto, events);
        } else if let Some(s) = self.live.get_mut(&key) {
            s.seen = true;
            if s.on {
                let _ = s.tail(&path);
            }
        }
    }
    fn legacy(&mut self, root: &Path, auto: bool, events: &mut Vec<Event>) {
        fn read(p: &Path) -> Option<Value> {
            let f = fs::File::open(p).ok()?;
            serde_json::from_reader(f.take(1048576)).ok()
        }
        for path in entries(root.join("session"))
            .flat_map(entries)
            .filter(|p| recent(p))
        {
            let Some(meta) = read(&path) else { continue };
            let Some(id) = meta["id"].as_str().filter(|id| valid_id(id)) else {
                continue;
            };
            let dir = folder(Path::new(meta["directory"].as_str().unwrap_or_default()));
            let s = self.session(&path, id.into(), "OpenCode", dir, auto, events);
            if !s.on {
                continue;
            }
            let mut parts = vec![];
            for msg in entries(root.join("message").join(id)).filter(|p| recent(p)) {
                let Some(msg) = read(&msg) else { continue };
                if msg["role"] != "assistant" {
                    continue;
                }
                let Some(mid) = msg["id"].as_str().filter(|id| valid_id(id)) else {
                    continue;
                };
                for part in entries(root.join("part").join(mid)) {
                    let Ok(t) = part.metadata().and_then(|m| m.modified()) else {
                        continue;
                    };
                    let time = t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
                    if time > s.since {
                        parts.push((time, part))
                    }
                }
            }
            parts.sort();
            for (time, path) in parts {
                if let Some(v) = read(&path) {
                    s.accept(&v);
                    s.since = time
                }
            }
        }
    }
    fn database(
        &mut self,
        path: &Path,
        auto: bool,
        events: &mut Vec<Event>,
    ) -> rusqlite::Result<()> {
        let Ok(mut uri) = reqwest::Url::from_file_path(path) else {
            return Ok(());
        };
        uri.set_query(Some("mode=ro"));
        let db = Connection::open_with_flags(
            uri.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )?;
        db.busy_timeout(Duration::ZERO)?;
        let roles = db.prepare("SELECT data FROM message WHERE id=?1").is_ok()
            && db.prepare("SELECT message_id FROM part").is_ok();
        let cutoff = millis() - 120000;
        let sql = bounded(&db, "session", "id,directory", "time_updated>?1");
        let mut stmt = db.prepare(&sql)?;
        let rows = stmt.query_map([cutoff], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, dir) = row?;
            let s = self.session(
                path,
                id.clone(),
                "OpenCode",
                folder(Path::new(&dir)),
                auto,
                events,
            );
            if !s.on {
                continue;
            }
            let cols = if roles {
                "time_updated,data,message_id"
            } else {
                "time_updated,data,NULL"
            };
            let sql = bounded(
                &db,
                "part",
                cols,
                "time_updated>?1 AND session_id=?2 AND length(CAST(data AS BLOB))<=1048576",
            );
            let mut parts = db.prepare(&sql)?;
            let mut updates = parts
                .query_map(rusqlite::params![s.since, id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            updates.sort_by_key(|u| u.0);
            for (time, data, mid) in updates {
                s.since = time;
                if let Some(mid) = mid {
                    let raw: String =
                        db.query_row("SELECT data FROM message WHERE id=?1", [mid], |r| r.get(0))?;
                    if !serde_json::from_str::<Value>(&raw).is_ok_and(|v| v["role"] == "assistant")
                    {
                        continue;
                    }
                }
                if let Ok(v) = serde_json::from_str(&data) {
                    s.accept(&v)
                }
            }
        }
        Ok(())
    }
    pub fn poll(&mut self, auto: bool, gap: Duration) -> Vec<Event> {
        let mut events = vec![];
        for s in self.live.values_mut() {
            s.seen = false
        }
        let home = env::home_dir().unwrap_or_default();
        let root = |key: &str, default: &str| {
            env::var_os(key)
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(default))
        };
        let mut days: Vec<_> = entries(root("CODEX_HOME", ".codex").join("sessions"))
            .flat_map(entries)
            .flat_map(entries)
            .collect();
        days.sort();
        for (index, day) in days.into_iter().rev().enumerate() {
            if index >= 3
                && index % 20 != self.sweep
                && !recent(&day)
                && !self.live.keys().any(|(p, _)| p.starts_with(&day))
            {
                continue;
            }
            for p in entries(&day) {
                if folder(&p).starts_with("rollout-") {
                    self.file(p, "Codex", &day, auto, &mut events)
                }
            }
        }
        self.sweep = (self.sweep + 1) % 20;
        for project in entries(root("CLAUDE_CONFIG_DIR", ".claude").join("projects")) {
            for p in entries(&project) {
                self.file(p, "Claude", &project, auto, &mut events)
            }
        }
        for (agent, base) in [("Gemini", ".gemini/tmp"), ("Qwen", ".qwen/tmp")] {
            for project in entries(home.join(base)) {
                for p in entries(project.join("chats")) {
                    if folder(&p).starts_with("session-") {
                        self.file(p, agent, &project, auto, &mut events)
                    }
                }
            }
        }
        // Check active sessions every poll, rotating through older directories
        // to catch resumed chats without walking the whole archive every two seconds.
        let grok = home.join(".grok/sessions");
        let mut dirs = vec![grok.clone()];
        while let Some(dir) = dirs.pop() {
            for (index, path) in entries(&dir).enumerate() {
                if path.ends_with("chat_history.jsonl") && path.is_file() {
                    self.file(
                        path,
                        "Grok",
                        dir.parent().unwrap_or(&dir),
                        auto,
                        &mut events,
                    );
                } else if path.is_dir()
                    && (self.sweep == index % 20
                        || recent(&path)
                        || self.live.keys().any(|(p, _)| p.starts_with(&path))
                        || dir.parent() != Some(grok.as_path()))
                {
                    dirs.push(path);
                }
            }
        }
        let mut roots = vec![home.join(".local/share/opencode")];
        for key in ["LOCALAPPDATA", "XDG_DATA_HOME"] {
            if let Some(p) = env::var_os(key) {
                roots.push(PathBuf::from(p).join("opencode"))
            }
        }
        roots.sort();
        roots.dedup();
        for root in roots {
            let db = root.join("opencode.db");
            if db.is_file() {
                if self.database(&db, auto, &mut events).is_err() {
                    for ((path, _), s) in &mut self.live {
                        if path == &db {
                            s.seen = true
                        }
                    }
                }
            } else {
                self.legacy(&root.join("storage"), auto, &mut events)
            }
        }
        self.finish(gap, &mut events);
        events
    }
    fn finish(&mut self, gap: Duration, events: &mut Vec<Event>) {
        self.live.retain(|_, s| {
            if s.on {
                if !s.seen {
                    events.push(s.event("done", "message", "Done".into()))
                } else if let Some(u) = s.throttle.ready(gap) {
                    events.push(s.event(
                        "working",
                        if u.kind == Kind::Thinking {
                            "thinking"
                        } else {
                            "message"
                        },
                        u.text,
                    ))
                }
            }
            s.seen
        });
    }
}
// Fall back to a bounded rowid window on installations without a time index.
fn bounded(db: &Connection, table: &str, cols: &str, filter: &str) -> String {
    let sql =
        format!("SELECT {cols} FROM {table} WHERE {filter} ORDER BY time_updated DESC LIMIT 128");
    let plan = db
        .query_row(
            &format!("EXPLAIN QUERY PLAN {sql}"),
            rusqlite::params_from_iter(std::iter::repeat_n(0, if table == "part" { 2 } else { 1 })),
            |r| r.get::<_, String>(3),
        )
        .unwrap_or_default();
    if plan.contains("SEARCH") && plan.contains("time_updated") {
        sql
    } else {
        format!("SELECT {cols} FROM {table} WHERE rowid IN (SELECT rowid FROM {table} ORDER BY rowid DESC LIMIT 512) AND {filter} ORDER BY time_updated DESC LIMIT 128")
    }
}
pub(crate) fn start(hub: CompanionHub, kernel: crate::kernel::Kernel) {
    tokio::spawn(async move {
        while !hub.shutdown_requested() {
            let h = hub.clone();
            let Ok(events) = tokio::task::spawn_blocking(move || {
                h.scanner().lock().poll(h.prefs().auto_narrate, GAP)
            })
            .await
            else {
                break;
            };
            for e in events {
                if e.state != "started" {
                    let _ = hub.report_from(
                        &kernel,
                        json!({"agent":e.agent,"state":e.state,(e.field):e.text}),
                        "local",
                    );
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn live_tail_from_end_and_truncation() {
        let d = tempfile::tempdir().unwrap();
        for (agent, line) in [
            (
                "Codex",
                r#"{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","content":[{"text":"New step"}]}}}"#,
            ),
            (
                "Claude",
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"New step"},{"type":"tool_use"}]}}"#,
            ),
            ("Grok", r#"{"type":"assistant","content":"New step"}"#),
            ("Qwen", r#"{"type":"qwen","content":"New step"}"#),
            ("Gemini", r#"{"type":"gemini","content":"New step"}"#),
        ] {
            let p = d.path().join("session-test.jsonl");
            fs::write(&p, format!("{line}\n")).unwrap();
            let mut scanner = Scanner::default();
            let mut events = vec![];
            scanner.file(p.clone(), agent, d.path(), false, &mut events);
            let id = scanner.live.values().next().unwrap().id.clone();
            scanner.toggle(&id, true);
            let s = scanner.live.values_mut().next().unwrap();
            s.tail(&p).unwrap();
            s.accept(&json!({"type":"user","content":"private prompt"}));
            s.accept(&json!({"type":"system","content":"private instructions"}));
            assert!(s.throttle.pending.take().is_none());
            writeln!(
                fs::OpenOptions::new().append(true).open(&p).unwrap(),
                "{line}"
            )
            .unwrap();
            s.tail(&p).unwrap();
            assert_eq!(s.throttle.ready(GAP).unwrap().text, "New step");
            fs::write(&p, format!("{}\n", line.replace("New step", "Other work"))).unwrap();
            s.tail(&p).unwrap();
            assert!(s.throttle.ready(GAP).is_none());
            assert_eq!(s.throttle.ready(Duration::ZERO).unwrap().text, "Other work");
            fs::OpenOptions::new().write(true).open(&p)
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(121))
                .unwrap();
            assert!(!recent(&p));
            s.seen = false;
            scanner.finish(GAP, &mut events);
            assert_eq!(events[0].state, "done");
        }
    }
    #[test]
    fn codex_summary_and_fallback() {
        let mut sc = Scanner::default();
        let s = sc.session(
            Path::new("rollout"),
            String::new(),
            "Codex",
            String::new(),
            true,
            &mut vec![],
        );
        s.accept(&json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"Reasoning","summary_text":[]}}}));
        assert!(s.throttle.pending.take().is_none());
        s.accept(&json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"Reasoning","summary_text":["Reviewing tests"]}}}));
        assert_eq!(s.throttle.pending.take().unwrap().kind, Kind::Thinking);
        let response = json!({"type":"response_item","payload":{"role":"assistant","content":[{"type":"output_text","text":"Fallback"}]}});
        s.accept(&response);
        s.accept(&json!({"type":"event_msg","payload":{"type":"task_complete"}}));
        assert_eq!(s.throttle.pending.take().unwrap().text, "Fallback");
        s.accept(&response);
        s.accept(&json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","content":[{"text":"Preferred"}]}}}));
        assert!(s.fallback.is_none());
        assert_eq!(s.throttle.pending.take().unwrap().text, "Preferred");
    }
    #[test]
    fn opencode_recent_readonly() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("opencode.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE session(id TEXT PRIMARY KEY,directory TEXT,time_updated INTEGER);
 CREATE TABLE part(session_id TEXT,time_updated INTEGER,data TEXT,message_id TEXT);
 CREATE TABLE message(id TEXT PRIMARY KEY,data TEXT);
 INSERT INTO message VALUES('m','{\"role\":\"assistant\"}');
 INSERT INTO session VALUES('old','/old',1);",
        )
        .unwrap();
        db.execute("INSERT INTO session VALUES('a','/project',?1)", [millis()])
            .unwrap();
        db.execute(
            "INSERT INTO part VALUES('a',?1,'{\"type\":\"text\",\"text\":\"Past\"}','m')",
            [millis()],
        )
        .unwrap();
        let mut sc = Scanner::default();
        let mut events = vec![];
        sc.database(&path, true, &mut events).unwrap();
        assert_eq!(sc.live.len(), 1);
        assert!(sc
            .live
            .values_mut()
            .next()
            .unwrap()
            .throttle
            .pending
            .take()
            .is_none());
        db.execute(
            "INSERT INTO part VALUES('a',?1,'{\"type\":\"reasoning\",\"text\":\"Checking\"}','m')",
            [millis() + 1],
        )
        .unwrap();
        sc.database(&path, true, &mut events).unwrap();
        sc.finish(GAP, &mut events);
        assert_eq!(events[1].text, "Checking");
    }
}
