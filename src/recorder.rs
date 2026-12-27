use crate::error::{OsMiniError, Result};
use crate::skills::{parse_skill_value, Skill, SkillStep};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedAction {
    pub tool: String,
    pub args: Value,
    pub recorded_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecorderStatus {
    pub recording: bool,
    pub started_ms: Option<u64>,
    pub action_count: usize,
    pub last_export: Option<String>,
}

#[derive(Default)]
struct RecorderInner {
    recording: bool,
    started_ms: Option<u64>,
    actions: Vec<RecordedAction>,
    last_export: Option<String>,
}

pub struct SessionRecorder {
    home: Option<PathBuf>,
    inner: Mutex<RecorderInner>,
}

impl SessionRecorder {
    pub fn new() -> Self {
        Self {
            home: None,
            inner: Mutex::new(RecorderInner::default()),
        }
    }

    pub fn open(home: PathBuf) -> Self {
        let recorder = Self {
            home: Some(home),
            inner: Mutex::new(RecorderInner::default()),
        };
        recorder.reload();
        recorder
    }

    fn persist_path(&self) -> Option<PathBuf> {
        self.home.as_ref().map(|home| home.join("recorder.json"))
    }

    fn reload(&self) {
        let Some(path) = self.persist_path() else {
            return;
        };
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(saved) = serde_json::from_str::<PersistedRecorder>(&raw) {
                let mut inner = self.inner.lock();
                inner.recording = saved.recording;
                inner.started_ms = saved.started_ms;
                inner.actions = saved.actions;
                inner.last_export = saved.last_export;
            }
        }
    }

    fn persist(&self, inner: &RecorderInner) {
        let Some(path) = self.persist_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let saved = PersistedRecorder {
            recording: inner.recording,
            started_ms: inner.started_ms,
            actions: inner.actions.clone(),
            last_export: inner.last_export.clone(),
        };
        if let Ok(raw) = serde_json::to_string_pretty(&saved) {
            let _ = std::fs::write(path, raw + "\n");
        }
    }

    pub fn start(&self) -> RecorderStatus {
        self.reload();
        let mut inner = self.inner.lock();
        inner.recording = true;
        inner.started_ms = Some(now_ms());
        inner.actions.clear();
        self.persist(&inner);
        status_of(&inner)
    }

    pub fn stop(&self) -> RecorderStatus {
        self.reload();
        let mut inner = self.inner.lock();
        inner.recording = false;
        self.persist(&inner);
        status_of(&inner)
    }

    pub fn status(&self) -> RecorderStatus {
        self.reload();
        status_of(&self.inner.lock())
    }

    pub fn is_recording(&self) -> bool {
        self.reload();
        self.inner.lock().recording
    }

    pub fn record(&self, tool: &str, args: Value) {
        if skip_tool(tool) {
            return;
        }
        self.reload();
        let mut inner = self.inner.lock();
        if !inner.recording {
            return;
        }
        let args = match &self.home {
            Some(home) => crate::secrets::scrub(home, args),
            None => args,
        };
        inner.actions.push(RecordedAction {
            tool: tool.to_string(),
            args: sanitize_args(args),
            recorded_ms: now_ms(),
        });
        self.persist(&inner);
    }

    pub fn actions(&self) -> Vec<RecordedAction> {
        self.reload();
        self.inner.lock().actions.clone()
    }

    pub fn export_skill(&self, name: &str, description: Option<&str>) -> Result<Skill> {
        self.reload();
        let inner = self.inner.lock();
        if inner.actions.is_empty() {
            return Err(OsMiniError::Invalid(
                "nothing was recorded yet; start recording, run some actions, then save".into(),
            ));
        }
        let skill = skill_from_actions(name, description, &inner.actions)?;
        match &self.home {
            Some(home) => Ok(serde_json::from_value(crate::secrets::scrub(
                home,
                serde_json::to_value(skill)?,
            ))?),
            None => Ok(skill),
        }
    }

    pub fn export_to_path(&self, name: &str, path: &Path, description: Option<&str>) -> Result<Skill> {
        let skill = self.export_skill(name, description)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let raw = serde_json::to_string_pretty(&skill)?;
        std::fs::write(path, raw + "\n")?;
        {
            let mut inner = self.inner.lock();
            inner.last_export = Some(path.display().to_string());
            self.persist(&inner);
        }
        Ok(skill)
    }

    // Only the human CLI may choose arbitrary host destinations.
    pub fn agent_skill_path(home: &Path, name: &str, requested: Option<&str>) -> Result<PathBuf> {
        crate::skills::validate_skill_name(name)?;
        let default = Self::default_skill_path(home, name);
        let path = requested.map(PathBuf::from).unwrap_or(default);
        if path.parent() != Some(home.join("skills").as_path())
            || path.extension().is_none_or(|ext| ext != "json")
        {
            return Err(OsMiniError::Permission("export only to the skills directory".into()));
        }
        let rel = path.strip_prefix(home).map_err(|_| OsMiniError::PathEscape(path.display().to_string()))?;
        crate::host::checked(&home.canonicalize()?, rel)?;
        Ok(path)
    }

    pub fn default_skill_path(home: &Path, name: &str) -> PathBuf {
        home.join("skills").join(format!("{name}.json"))
    }
}

impl Default for SessionRecorder {
    fn default() -> Self {
        Self::new()
    }
}

pub fn skill_from_actions(
    name: &str,
    description: Option<&str>,
    actions: &[RecordedAction],
) -> Result<Skill> {
    crate::skills::validate_skill_name(name)?;
    let mut steps = Vec::new();
    for (i, action) in actions.iter().enumerate() {
        if let Some(step) = action_to_step(i + 1, action) {
            steps.push(step);
        }
    }
    if steps.is_empty() {
        return Err(OsMiniError::Invalid(
            "the recorded actions cannot be turned into a skill".into(),
        ));
    }
    let skill_value = json!({
        "name": name,
        "description": description.unwrap_or("Saved from a recorded OSminiAI session. Run it again without spending AI tokens."),
        "snapshot_before": true,
        "rollback_on_error": false,
        "steps": steps,
    });
    parse_skill_value(skill_value)
}

fn action_to_step(index: usize, action: &RecordedAction) -> Option<SkillStep> {
    let id = format!("step-{index}");
    let args = action.args.clone();
    match action.tool.as_str() {
        "vfs_read" | "vfs_write" | "http_fetch" | "wasm_run" => Some(SkillStep {
            id,
            action: action.tool.clone(),
            tool: None,
            args,
        }),
        "snapshot_create" | "snapshot" => Some(SkillStep {
            id,
            action: "snapshot".into(),
            tool: None,
            args,
        }),
        "skills_run" => Some(SkillStep {
            id,
            action: "run_skill".into(),
            tool: None,
            args,
        }),
        other if other.starts_with("headless_") => Some(SkillStep {
            id,
            action: "adapter".into(),
            tool: Some(other.to_string()),
            args,
        }),
        "vfs_append" => Some(SkillStep {
            id,
            action: "vfs_write".into(),
            tool: None,
            args,
        }),
        _ => None,
    }
}

fn skip_tool(tool: &str) -> bool {
    if tool.starts_with("desktop_") { return true; }
    matches!(
        tool,
        "session_list"
            | "kernel_info"
            | "adapters_list"
            | "skills_list"
            | "tools_list"
            | "tools_catalog"
            | "recorder_start"
            | "recorder_stop"
            | "recorder_status"
            | "recorder_save"
            | "recorder_export"
            | "approvals_list"
            | "approvals_decide"
            | "local_ai_status"
    )
}

fn sanitize_args(mut args: Value) -> Value {
    if let Some(obj) = args.as_object_mut() {
        obj.remove("session");
        obj.remove("snapshot");
    }
    args
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct PersistedRecorder {
    recording: bool,
    started_ms: Option<u64>,
    actions: Vec<RecordedAction>,
    last_export: Option<String>,
}

fn status_of(inner: &RecorderInner) -> RecorderStatus {
    RecorderStatus {
        recording: inner.recording,
        started_ms: inner.started_ms,
        action_count: inner.actions.len(),
        last_export: inner.last_export.clone(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn records_actions_and_exports_valid_skill_json() {
        let recorder = SessionRecorder::new();
        recorder.start();
        recorder.record(
            "vfs_write",
            json!({"session": "default", "path": "notes.txt", "content": "hello"}),
        );
        recorder.record(
            "headless_browser_screenshot",
            json!({"url": "https://example.com", "output": "shot.png"}),
        );
        recorder.stop();
        let skill = recorder.export_skill("save-notes", None).unwrap();
        assert_eq!(skill.name, "save-notes");
        assert_eq!(skill.steps.len(), 2);
        assert_eq!(skill.steps[0].action, "vfs_write");
        assert_eq!(skill.steps[1].action, "adapter");
        assert_eq!(
            skill.steps[1].tool.as_deref(),
            Some("headless_browser_screenshot")
        );
        let raw = serde_json::to_value(&skill).unwrap();
        parse_skill_value(raw).unwrap();
    }
}
