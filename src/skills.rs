use crate::error::{OsMiniError, Result};
use crate::http_tool::HttpRequest;
use crate::kernel::Kernel;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_SKILL_BYTES: u64 = 256 * 1024;
const MAX_STEPS: usize = 64;
const MAX_NAME_LEN: usize = 64;
const MAX_TEMPLATE_CHARS: usize = 256 * 1024;

const ADAPTER_TOOLS: &[&str] = &[
    "headless_browser_dump_dom",
    "headless_browser_screenshot",
    "headless_browser_pdf",
    "headless_browser_interact",
    "headless_blender_render",
    "headless_blender_python",
    "headless_custom_run",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillInput {
    #[serde(default = "default_input_type", rename = "type")]
    pub input_type: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillStep {
    pub id: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub inputs: BTreeMap<String, SkillInput>,
    #[serde(default = "default_true")]
    pub snapshot_before: bool,
    #[serde(default)]
    pub rollback_on_error: bool,
    pub steps: Vec<SkillStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub source: String,
    pub step_count: usize,
    pub snapshot_before: bool,
    pub rollback_on_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRecord {
    #[serde(flatten)]
    pub skill: Skill,
    pub source: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillStepResult {
    pub id: String,
    pub action: String,
    pub ok: bool,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRunResult {
    pub ok: bool,
    pub name: String,
    pub session: String,
    pub dry_run: bool,
    pub inputs: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    pub rolled_back: bool,
    pub steps: Vec<SkillStepResult>,
    pub artifacts: Vec<String>,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_steps: Option<Vec<SkillStep>>,
}

#[derive(Debug, Clone)]
struct LoadedSkill {
    skill: Skill,
    source: String,
    path: PathBuf,
}

struct TemplateContext<'a> {
    inputs: &'a BTreeMap<String, Value>,
    steps: &'a BTreeMap<String, Value>,
}

fn default_true() -> bool {
    true
}

fn default_input_type() -> String {
    "string".into()
}

pub fn validate_skill_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(OsMiniError::Invalid("skill name is empty".into()));
    }
    if name.len() > MAX_NAME_LEN {
        return Err(OsMiniError::Invalid(format!(
            "skill name is longer than {MAX_NAME_LEN} characters"
        )));
    }
    if name.contains('\0')
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains(':')
    {
        return Err(OsMiniError::Invalid(format!(
            "skill name '{name}' is not a safe slug"
        )));
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(OsMiniError::Invalid("skill name is empty".into()));
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Err(OsMiniError::Invalid(format!(
            "skill name '{name}' must be kebab-case"
        )));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(OsMiniError::Invalid(format!(
            "skill name '{name}' must be kebab-case"
        )));
    }
    if name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        return Err(OsMiniError::Invalid(format!(
            "skill name '{name}' must be kebab-case"
        )));
    }
    Ok(())
}

pub fn parse_skill_json(raw: &str) -> Result<Skill> {
    if raw.len() as u64 > MAX_SKILL_BYTES {
        return Err(OsMiniError::Limit(format!(
            "skill file is larger than {MAX_SKILL_BYTES} bytes"
        )));
    }
    let value: Value = serde_json::from_str(raw)?;
    parse_skill_value(value)
}

pub fn parse_skill_value(value: Value) -> Result<Skill> {
    let obj = value
        .as_object()
        .ok_or_else(|| OsMiniError::Invalid("skill must be a JSON object".into()))?;
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| OsMiniError::Invalid("skill is missing name".into()))?
        .to_string();
    validate_skill_name(&name)?;
    let description = obj
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if description.contains('\0') {
        return Err(OsMiniError::Invalid(
            "skill description contains NUL".into(),
        ));
    }
    let inputs = parse_inputs(obj.get("inputs"))?;
    let snapshot_before = obj
        .get("snapshot_before")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let rollback_on_error = obj
        .get("rollback_on_error")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let steps_val = obj
        .get("steps")
        .ok_or_else(|| OsMiniError::Invalid("skill is missing steps".into()))?;
    let steps = parse_steps(steps_val)?;
    if steps.is_empty() {
        return Err(OsMiniError::Invalid(
            "skill must contain at least one step".into(),
        ));
    }
    if steps.len() > MAX_STEPS {
        return Err(OsMiniError::Limit(format!(
            "skill has more than {MAX_STEPS} steps"
        )));
    }
    Ok(Skill {
        name,
        description,
        inputs,
        snapshot_before,
        rollback_on_error,
        steps,
    })
}

fn parse_inputs(value: Option<&Value>) -> Result<BTreeMap<String, SkillInput>> {
    let mut out = BTreeMap::new();
    let Some(value) = value else {
        return Ok(out);
    };
    match value {
        Value::Object(map) => {
            for (name, spec) in map {
                validate_input_name(name)?;
                out.insert(name.clone(), parse_input_spec(spec)?);
            }
        }
        Value::Array(items) => {
            for item in items {
                let obj = item.as_object().ok_or_else(|| {
                    OsMiniError::Invalid("each input must be an object with a name".into())
                })?;
                let name = obj
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| OsMiniError::Invalid("input is missing name".into()))?;
                validate_input_name(name)?;
                out.insert(name.to_string(), parse_input_spec(item)?);
            }
        }
        _ => {
            return Err(OsMiniError::Invalid(
                "inputs must be an object or array".into(),
            ))
        }
    }
    Ok(out)
}

fn parse_input_spec(spec: &Value) -> Result<SkillInput> {
    match spec {
        Value::String(description) => Ok(SkillInput {
            input_type: "string".into(),
            description: description.clone(),
            required: true,
            default: None,
        }),
        Value::Object(obj) => {
            let input_type = obj
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("string")
                .to_string();
            if !matches!(
                input_type.as_str(),
                "string" | "number" | "integer" | "boolean" | "bool"
            ) {
                return Err(OsMiniError::Invalid(format!(
                    "unsupported input type '{input_type}'"
                )));
            }
            let description = obj
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let default = obj.get("default").cloned();
            let required = obj
                .get("required")
                .and_then(|v| v.as_bool())
                .unwrap_or(default.is_none());
            Ok(SkillInput {
                input_type,
                description,
                required,
                default,
            })
        }
        _ => Err(OsMiniError::Invalid(
            "input spec must be a string or object".into(),
        )),
    }
}

fn validate_input_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.contains('\0')
        || name.contains('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains("{{")
        || name.contains("}}")
    {
        return Err(OsMiniError::Invalid(format!(
            "input name '{name}' is not allowed"
        )));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(OsMiniError::Invalid(format!(
            "input name '{name}' must use letters, numbers, '_' or '-'"
        )));
    }
    Ok(())
}

fn parse_steps(value: &Value) -> Result<Vec<SkillStep>> {
    let items = value
        .as_array()
        .ok_or_else(|| OsMiniError::Invalid("steps must be an array".into()))?;
    let mut steps = Vec::new();
    let mut seen = HashSet::new();
    for (idx, item) in items.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| OsMiniError::Invalid(format!("step {idx} must be an object")))?;
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("step-{}", idx + 1));
        validate_step_id(&id)?;
        if !seen.insert(id.clone()) {
            return Err(OsMiniError::Invalid(format!("duplicate step id '{id}'")));
        }
        let action = obj
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or_else(|| OsMiniError::Invalid(format!("step '{id}' is missing action")))?
            .to_string();
        let tool = obj
            .get("tool")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let mut args = match obj.get("args") {
            Some(Value::Object(map)) => Value::Object(map.clone()),
            Some(Value::Array(items)) => json!({ "args": items }),
            Some(other) => {
                return Err(OsMiniError::Invalid(format!(
                    "step '{id}' args must be an object or array, got {other}"
                )))
            }
            None => json!({}),
        };
        if let Some(map) = args.as_object_mut() {
            for (key, val) in obj {
                if matches!(key.as_str(), "id" | "action" | "tool" | "args" | "label") {
                    continue;
                }
                map.entry(key.clone()).or_insert_with(|| val.clone());
            }
        }
        let step = SkillStep {
            id,
            action,
            tool,
            args,
        };
        validate_step_action(&step)?;
        steps.push(step);
    }
    Ok(steps)
}

fn validate_step_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 64
        || id.contains('\0')
        || id.contains('.')
        || id.contains('/')
        || id.contains('\\')
        || id.contains("{{")
    {
        return Err(OsMiniError::Invalid(format!("step id '{id}' is not allowed")));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(OsMiniError::Invalid(format!(
            "step id '{id}' must use letters, numbers, '_' or '-'"
        )));
    }
    Ok(())
}

fn validate_step_action(step: &SkillStep) -> Result<()> {
    match step.action.as_str() {
        "vfs_read" | "vfs_write" | "snapshot" | "http_fetch" | "wasm_run" => Ok(()),
        "adapter" | "custom" => {
            let tool = resolved_adapter_tool(step)?;
            if ADAPTER_TOOLS.contains(&tool.as_str()) {
                Ok(())
            } else {
                Err(OsMiniError::Invalid(format!(
                    "step '{}' uses unknown adapter tool '{tool}'",
                    step.id
                )))
            }
        }
        other if ADAPTER_TOOLS.contains(&other) => Ok(()),
        other => Err(OsMiniError::Invalid(format!(
            "step '{}' uses unknown action '{other}'",
            step.id
        ))),
    }
}

fn resolved_adapter_tool(step: &SkillStep) -> Result<String> {
    if step.action == "custom" {
        return Ok("headless_custom_run".into());
    }
    if ADAPTER_TOOLS.contains(&step.action.as_str()) {
        return Ok(step.action.clone());
    }
    if let Some(tool) = &step.tool {
        return Ok(tool.clone());
    }
    if let Some(tool) = step.args.get("tool").and_then(|v| v.as_str()) {
        return Ok(tool.to_string());
    }
    Err(OsMiniError::Invalid(format!(
        "step '{}' needs a tool name",
        step.id
    )))
}

pub fn skill_search_dirs(home: &Path) -> Vec<(PathBuf, &'static str)> {
    let mut dirs = Vec::new();
    dirs.push((home.join("skills"), "home"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join("skills");
            if beside != home.join("skills") {
                dirs.push((beside, "bundled"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local = cwd.join("skills");
        if !dirs.iter().any(|(path, _)| path == &local) {
            dirs.push((local, "bundled"));
        }
    }
    dirs
}

fn load_all(home: &Path) -> Result<BTreeMap<String, LoadedSkill>> {
    let mut found = BTreeMap::new();
    for (dir, source) in skill_search_dirs(home) {
        if !dir.is_dir() {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let loaded = match load_skill_file(&path, source) {
                Ok(skill) => skill,
                Err(_) => continue,
            };
            found.entry(loaded.skill.name.clone()).or_insert(loaded);
        }
    }
    Ok(found)
}

fn load_skill_file(path: &Path, source: &str) -> Result<LoadedSkill> {
    let meta = fs::metadata(path)?;
    if meta.len() > MAX_SKILL_BYTES {
        return Err(OsMiniError::Limit(format!(
            "skill file {} is too large",
            path.display()
        )));
    }
    let raw = fs::read_to_string(path)?;
    let skill = parse_skill_json(&raw)?;
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        if stem != skill.name {
            return Err(OsMiniError::Invalid(format!(
                "skill file {} does not match name '{}'",
                path.display(),
                skill.name
            )));
        }
    }
    Ok(LoadedSkill {
        skill,
        source: source.to_string(),
        path: path.to_path_buf(),
    })
}

pub fn list_skills(home: &Path) -> Result<Vec<SkillSummary>> {
    let mut out: Vec<_> = load_all(home)?
        .into_values()
        .map(|loaded| SkillSummary {
            name: loaded.skill.name,
            description: loaded.skill.description,
            source: loaded.source,
            step_count: loaded.skill.steps.len(),
            snapshot_before: loaded.skill.snapshot_before,
            rollback_on_error: loaded.skill.rollback_on_error,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn get_skill(home: &Path, name: &str) -> Result<SkillRecord> {
    validate_skill_name(name)?;
    let loaded = load_all(home)?
        .remove(name)
        .ok_or_else(|| OsMiniError::NotFound(format!("skill {name}")))?;
    Ok(SkillRecord {
        skill: loaded.skill,
        source: loaded.source,
        path: loaded.path.display().to_string(),
    })
}

pub fn save_skill(home: &Path, skill: Skill) -> Result<SkillRecord> {
    validate_skill_name(&skill.name)?;
    let dir = home.join("skills");
    fs::create_dir_all(&dir)?;
    let path = skill_home_path(home, &skill.name)?;
    let pretty = serde_json::to_string_pretty(&skill)?;
    fs::write(&path, pretty + "\n")?;
    Ok(SkillRecord {
        skill,
        source: "home".into(),
        path: path.display().to_string(),
    })
}

pub fn save_skill_json(home: &Path, raw: &str) -> Result<SkillRecord> {
    save_skill(home, parse_skill_json(raw)?)
}

pub fn remove_skill(home: &Path, name: &str) -> Result<SkillRecord> {
    validate_skill_name(name)?;
    let path = skill_home_path(home, name)?;
    if !path.is_file() {
        return Err(OsMiniError::NotFound(format!(
            "installed skill {name} was not found in {}",
            home.join("skills").display()
        )));
    }
    let record = load_skill_file(&path, "home")?;
    fs::remove_file(&path)?;
    Ok(SkillRecord {
        skill: record.skill,
        source: record.source,
        path: record.path.display().to_string(),
    })
}

fn skill_home_path(home: &Path, name: &str) -> Result<PathBuf> {
    validate_skill_name(name)?;
    let dir = home.join("skills");
    let path = dir.join(format!("{name}.json"));
    if path.parent() != Some(dir.as_path()) {
        return Err(OsMiniError::Invalid(
            "skill path escaped the skills directory".into(),
        ));
    }
    Ok(path)
}

pub fn resolve_inputs(
    skill: &Skill,
    provided: &BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Value>> {
    let mut resolved = BTreeMap::new();
    for (name, spec) in &skill.inputs {
        let value = if let Some(value) = provided.get(name) {
            coerce_input(name, spec, value.clone())?
        } else if let Some(default) = &spec.default {
            coerce_input(name, spec, default.clone())?
        } else if spec.required {
            return Err(OsMiniError::Invalid(format!(
                "missing required input '{name}'"
            )));
        } else {
            continue;
        };
        resolved.insert(name.clone(), value);
    }
    for name in provided.keys() {
        if !skill.inputs.contains_key(name) {
            return Err(OsMiniError::Invalid(format!(
                "unknown input '{name}' for skill {}",
                skill.name
            )));
        }
    }
    Ok(resolved)
}

fn coerce_input(name: &str, spec: &SkillInput, value: Value) -> Result<Value> {
    match spec.input_type.as_str() {
        "string" => match value {
            Value::String(s) => Ok(Value::String(s)),
            Value::Number(n) => Ok(Value::String(n.to_string())),
            Value::Bool(b) => Ok(Value::String(b.to_string())),
            other => Err(OsMiniError::Invalid(format!(
                "input '{name}' must be a string, got {other}"
            ))),
        },
        "boolean" | "bool" => match value {
            Value::Bool(b) => Ok(Value::Bool(b)),
            Value::String(s) if s.eq_ignore_ascii_case("true") => Ok(Value::Bool(true)),
            Value::String(s) if s.eq_ignore_ascii_case("false") => Ok(Value::Bool(false)),
            other => Err(OsMiniError::Invalid(format!(
                "input '{name}' must be true or false, got {other}"
            ))),
        },
        "integer" => match value {
            Value::Number(n) if n.is_i64() || n.is_u64() => Ok(Value::Number(n)),
            Value::String(s) => {
                let parsed: i64 = s.parse().map_err(|_| {
                    OsMiniError::Invalid(format!("input '{name}' must be an integer"))
                })?;
                Ok(json!(parsed))
            }
            other => Err(OsMiniError::Invalid(format!(
                "input '{name}' must be an integer, got {other}"
            ))),
        },
        "number" => match value {
            Value::Number(n) => Ok(Value::Number(n)),
            Value::String(s) => {
                let parsed: f64 = s.parse().map_err(|_| {
                    OsMiniError::Invalid(format!("input '{name}' must be a number"))
                })?;
                serde_json::Number::from_f64(parsed)
                    .map(Value::Number)
                    .ok_or_else(|| OsMiniError::Invalid(format!("input '{name}' is not a finite number")))
            }
            other => Err(OsMiniError::Invalid(format!(
                "input '{name}' must be a number, got {other}"
            ))),
        },
        other => Err(OsMiniError::Invalid(format!(
            "unsupported input type '{other}'"
        ))),
    }
}

pub fn substitute_value(value: &Value, ctx_inputs: &BTreeMap<String, Value>, ctx_steps: &BTreeMap<String, Value>, strict: bool) -> Result<Value> {
    let ctx = TemplateContext {
        inputs: ctx_inputs,
        steps: ctx_steps,
    };
    substitute_inner(value, &ctx, strict)
}

fn substitute_inner(value: &Value, ctx: &TemplateContext<'_>, strict: bool) -> Result<Value> {
    match value {
        Value::String(text) => substitute_string(text, ctx, strict),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(substitute_inner(item, ctx, strict)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, val) in map {
                let new_key = match substitute_string(key, ctx, strict)? {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                out.insert(new_key, substitute_inner(val, ctx, strict)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

fn substitute_string(text: &str, ctx: &TemplateContext<'_>, strict: bool) -> Result<Value> {
    if text.len() > MAX_TEMPLATE_CHARS {
        return Err(OsMiniError::Limit("template string is too large".into()));
    }
    if let Some(path) = whole_template(text) {
        return match lookup(ctx, path) {
            Some(value) => Ok(value.clone()),
            None if strict => Err(OsMiniError::Invalid(format!(
                "unknown template variable '{{{{{path}}}}}'"
            ))),
            None => Ok(Value::String(text.to_string())),
        };
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(OsMiniError::Invalid(
                "unterminated template variable".into(),
            ));
        };
        let path = after[..end].trim();
        match lookup(ctx, path) {
            Some(value) => out.push_str(&stringify_template(value)),
            None if strict => {
                return Err(OsMiniError::Invalid(format!(
                    "unknown template variable '{{{{{path}}}}}'"
                )))
            }
            None => {
                out.push_str("{{");
                out.push_str(path);
                out.push_str("}}");
            }
        }
        rest = &after[end + 2..];
        if out.len() > MAX_TEMPLATE_CHARS {
            return Err(OsMiniError::Limit("substituted text is too large".into()));
        }
    }
    out.push_str(rest);
    Ok(Value::String(out))
}

fn whole_template(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    if trimmed.starts_with("{{") && trimmed.ends_with("}}") && trimmed.matches("{{").count() == 1 {
        let inner = trimmed[2..trimmed.len() - 2].trim();
        if !inner.is_empty() && !inner.contains("{{") && !inner.contains("}}") {
            return Some(inner);
        }
    }
    None
}

fn lookup<'a>(ctx: &'a TemplateContext<'a>, path: &str) -> Option<&'a Value> {
    if path.is_empty() || path.contains('\0') || path.contains("..") {
        return None;
    }
    let mut parts = path.split('.');
    let first = parts.next()?;
    if first == "steps" {
        let id = parts.next()?;
        let mut current = ctx.steps.get(id)?;
        for part in parts {
            current = match current {
                Value::Object(map) => map.get(part)?,
                Value::Array(items) => {
                    let idx: usize = part.parse().ok()?;
                    items.get(idx)?
                }
                _ => return None,
            };
        }
        Some(current)
    } else if first == "inputs" {
        let name = parts.next()?;
        let mut current = ctx.inputs.get(name)?;
        for part in parts {
            current = current.get(part)?;
        }
        Some(current)
    } else {
        let mut current = ctx.inputs.get(first)?;
        for part in parts {
            current = current.get(part)?;
        }
        Some(current)
    }
}

fn stringify_template(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn resolve_steps(
    skill: &Skill,
    inputs: &BTreeMap<String, Value>,
    step_outputs: &BTreeMap<String, Value>,
    strict: bool,
) -> Result<Vec<SkillStep>> {
    let mut resolved = Vec::new();
    for step in &skill.steps {
        let args = substitute_value(&step.args, inputs, step_outputs, strict)?;
        let tool = match &step.tool {
            Some(tool) => match substitute_string(
                tool,
                &TemplateContext {
                    inputs,
                    steps: step_outputs,
                },
                strict,
            )? {
                Value::String(s) => Some(s),
                other => Some(other.to_string()),
            },
            None => None,
        };
        resolved.push(SkillStep {
            id: step.id.clone(),
            action: step.action.clone(),
            tool,
            args,
        });
    }
    Ok(resolved)
}

impl Kernel {
    pub fn skills_list(&self) -> Result<Vec<SkillSummary>> {
        list_skills(&self.config().home)
    }

    pub fn skills_get(&self, name: &str) -> Result<SkillRecord> {
        get_skill(&self.config().home, name)
    }

    pub fn skills_save(&self, skill: Skill) -> Result<SkillRecord> {
        let record = save_skill(&self.config().home, skill)?;
        self.record(
            "skill",
            None,
            format!("Saved skill '{}'", record.skill.name),
            json!({"op": "save", "name": record.skill.name}),
        );
        Ok(record)
    }

    pub fn skills_save_json(&self, raw: &str) -> Result<SkillRecord> {
        self.skills_save(parse_skill_json(raw)?)
    }

    pub fn skills_remove(&self, name: &str) -> Result<SkillRecord> {
        let record = remove_skill(&self.config().home, name)?;
        self.record(
            "skill",
            None,
            format!("Removed skill '{name}'"),
            json!({"op": "remove", "name": name}),
        );
        Ok(record)
    }

    pub async fn skills_run(
        &self,
        session_id: &str,
        name: &str,
        vars: BTreeMap<String, Value>,
        dry_run: bool,
    ) -> Result<SkillRunResult> {
        let started = Instant::now();
        let record = self.skills_get(name)?;
        let skill = record.skill;
        let inputs = resolve_inputs(&skill, &vars)?;
        self.session(session_id)?;

        if dry_run {
            let resolved = resolve_steps(&skill, &inputs, &BTreeMap::new(), false)?;
            let result = SkillRunResult {
                ok: true,
                name: skill.name.clone(),
                session: session_id.to_string(),
                dry_run: true,
                inputs,
                snapshot_id: None,
                rolled_back: false,
                steps: resolved
                    .iter()
                    .map(|step| SkillStepResult {
                        id: step.id.clone(),
                        action: step.action.clone(),
                        ok: true,
                        duration_ms: 0,
                        output: Some(json!({"args": step.args, "tool": step.tool})),
                        error: None,
                    })
                    .collect(),
                artifacts: Vec::new(),
                duration_ms: started.elapsed().as_millis() as u64,
                error: None,
                resolved_steps: Some(resolved),
            };
            self.record(
                "skill",
                Some(session_id),
                format!("Previewed skill '{}'", skill.name),
                json!({"op": "dry_run", "name": skill.name}),
            );
            return Ok(result);
        }

        let take_snapshot = skill.snapshot_before || skill.rollback_on_error;
        let mut snapshot_id = None;
        if take_snapshot {
            match self.snapshot_create(session_id, Some(&format!("before-skill-{}", skill.name))) {
                Ok(meta) => snapshot_id = Some(meta.id),
                Err(err) => {
                    let result = SkillRunResult {
                        ok: false,
                        name: skill.name.clone(),
                        session: session_id.to_string(),
                        dry_run: false,
                        inputs,
                        snapshot_id: None,
                        rolled_back: false,
                        steps: Vec::new(),
                        artifacts: Vec::new(),
                        duration_ms: started.elapsed().as_millis() as u64,
                        error: Some(err.to_string()),
                        resolved_steps: None,
                    };
                    self.record(
                        "skill",
                        Some(session_id),
                        format!("Skill '{}' could not save a restore point", skill.name),
                        json!({"op": "snapshot", "name": skill.name, "ok": false, "error": err.to_string()}),
                    );
                    return Ok(result);
                }
            }
        }

        self.record(
            "skill",
            Some(session_id),
            format!("Started skill '{}'", skill.name),
            json!({"op": "run", "name": skill.name, "snapshot_id": snapshot_id}),
        );

        let mut step_outputs = BTreeMap::new();
        let mut step_results = Vec::new();
        let mut artifacts = Vec::new();
        let mut failed: Option<String> = None;

        for step in &skill.steps {
            let step_started = Instant::now();
            let resolved_args = match substitute_value(&step.args, &inputs, &step_outputs, true) {
                Ok(args) => args,
                Err(err) => {
                    failed = Some(err.to_string());
                    step_results.push(SkillStepResult {
                        id: step.id.clone(),
                        action: step.action.clone(),
                        ok: false,
                        duration_ms: step_started.elapsed().as_millis() as u64,
                        output: None,
                        error: failed.clone(),
                    });
                    break;
                }
            };
            let mut resolved_step = step.clone();
            resolved_step.args = resolved_args;
            if let Some(tool) = &step.tool {
                match substitute_string(
                    tool,
                    &TemplateContext {
                        inputs: &inputs,
                        steps: &step_outputs,
                    },
                    true,
                ) {
                    Ok(Value::String(s)) => resolved_step.tool = Some(s),
                    Ok(other) => resolved_step.tool = Some(other.to_string()),
                    Err(err) => {
                        failed = Some(err.to_string());
                        step_results.push(SkillStepResult {
                            id: step.id.clone(),
                            action: step.action.clone(),
                            ok: false,
                            duration_ms: step_started.elapsed().as_millis() as u64,
                            output: None,
                            error: failed.clone(),
                        });
                        break;
                    }
                }
            }

            match self.run_skill_step(session_id, &resolved_step).await {
                Ok(output) => {
                    collect_artifacts(&resolved_step, &output, &mut artifacts);
                    step_outputs.insert(step.id.clone(), output.clone());
                    step_results.push(SkillStepResult {
                        id: step.id.clone(),
                        action: step.action.clone(),
                        ok: true,
                        duration_ms: step_started.elapsed().as_millis() as u64,
                        output: Some(output),
                        error: None,
                    });
                    self.record(
                        "skill",
                        Some(session_id),
                        format!("Skill '{}' finished step '{}'", skill.name, step.id),
                        json!({"op": "step", "name": skill.name, "step": step.id, "ok": true}),
                    );
                }
                Err(err) => {
                    failed = Some(err.to_string());
                    step_results.push(SkillStepResult {
                        id: step.id.clone(),
                        action: step.action.clone(),
                        ok: false,
                        duration_ms: step_started.elapsed().as_millis() as u64,
                        output: None,
                        error: failed.clone(),
                    });
                    self.record(
                        "skill",
                        Some(session_id),
                        format!("Skill '{}' failed at step '{}'", skill.name, step.id),
                        json!({"op": "step", "name": skill.name, "step": step.id, "ok": false, "error": err.to_string()}),
                    );
                    break;
                }
            }
        }

        let mut rolled_back = false;
        if failed.is_some() && skill.rollback_on_error {
            if let Some(id) = &snapshot_id {
                match self.snapshot_rollback(session_id, id) {
                    Ok(_) => {
                        rolled_back = true;
                        self.record(
                            "skill",
                            Some(session_id),
                            format!("Rolled back skill '{}' after an error", skill.name),
                            json!({"op": "rollback", "name": skill.name, "snapshot_id": id}),
                        );
                    }
                    Err(err) => {
                        failed = Some(format!(
                            "{}; rollback failed: {err}",
                            failed.clone().unwrap_or_default()
                        ));
                    }
                }
            }
        }

        let ok = failed.is_none();
        let result = SkillRunResult {
            ok,
            name: skill.name.clone(),
            session: session_id.to_string(),
            dry_run: false,
            inputs,
            snapshot_id,
            rolled_back,
            steps: step_results,
            artifacts,
            duration_ms: started.elapsed().as_millis() as u64,
            error: failed,
            resolved_steps: None,
        };
        self.record(
            "skill",
            Some(session_id),
            if ok {
                format!("Finished skill '{}'", skill.name)
            } else {
                format!("Skill '{}' did not finish", skill.name)
            },
            json!({"op": "finish", "name": skill.name, "ok": ok, "rolled_back": rolled_back}),
        );
        Ok(result)
    }

    async fn run_skill_step(&self, session_id: &str, step: &SkillStep) -> Result<Value> {
        match step.action.as_str() {
            "vfs_write" => {
                let path = required_arg(&step.args, "path")?;
                let content = arg_string(&step.args, "content").unwrap_or_default();
                self.vfs_write(session_id, &path, content.as_bytes())?;
                Ok(json!({"ok": true, "path": path, "bytes": content.len(), "stdout": content}))
            }
            "vfs_read" => {
                let path = required_arg(&step.args, "path")?;
                let bytes = self.vfs_read(session_id, &path)?;
                let content = String::from_utf8_lossy(&bytes).into_owned();
                Ok(json!({
                    "path": path,
                    "content": content,
                    "stdout": content,
                    "bytes": bytes.len()
                }))
            }
            "snapshot" => {
                let name = arg_string(&step.args, "name");
                let meta = self.snapshot_create(session_id, name.as_deref())?;
                Ok(serde_json::to_value(meta)?)
            }
            "http_fetch" => {
                let req = HttpRequest {
                    method: arg_string(&step.args, "method").unwrap_or_else(|| "GET".into()),
                    url: required_arg(&step.args, "url")?,
                    headers: header_map(&step.args),
                    body: arg_string(&step.args, "body"),
                    extract_text: step
                        .args
                        .get("extract_text")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true),
                };
                let response = self.http_fetch(session_id, req).await?;
                let mut value = serde_json::to_value(&response)?;
                if let Some(obj) = value.as_object_mut() {
                    obj.insert(
                        "stdout".into(),
                        Value::String(
                            response
                                .text
                                .clone()
                                .unwrap_or_else(|| response.body.clone()),
                        ),
                    );
                }
                Ok(value)
            }
            "wasm_run" => {
                let wasm = load_skill_wasm(self, session_id, &step.args)?;
                let func = arg_string(&step.args, "func");
                let func_args = step
                    .args
                    .get("func_args")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_i64().map(|n| n as i32))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let wasm_args = string_array(&step.args, "args");
                let stdin = arg_string(&step.args, "stdin").unwrap_or_default();
                let fuel = step.args.get("fuel").and_then(|v| v.as_u64());
                let timeout_ms = step.args.get("timeout_ms").and_then(|v| v.as_u64());
                let result = self.wasm_run(
                    session_id,
                    &wasm,
                    &wasm_args,
                    stdin.as_bytes(),
                    func.as_deref(),
                    &func_args,
                    fuel,
                    timeout_ms,
                )?;
                Ok(serde_json::to_value(result)?)
            }
            _ => {
                let tool = resolved_adapter_tool(step)?;
                let mut args = step.args.clone();
                if let Some(obj) = args.as_object_mut() {
                    obj.remove("tool");
                }
                let result = self.adapter_run(session_id, &tool, args).await?;
                if result.status != 0 {
                    return Err(OsMiniError::Other(format!(
                        "adapter tool {tool} exited with status {}",
                        result.status
                    )));
                }
                Ok(serde_json::to_value(result)?)
            }
        }
    }
}

fn collect_artifacts(step: &SkillStep, output: &Value, artifacts: &mut Vec<String>) {
    if let Some(path) = output.get("path").and_then(|v| v.as_str()) {
        artifacts.push(path.to_string());
    }
    if let Some(outputs) = output.get("outputs").and_then(|v| v.as_array()) {
        for item in outputs {
            if let Some(path) = item.as_str() {
                artifacts.push(path.to_string());
            }
        }
    }
    if step.action == "snapshot" {
        if let Some(id) = output.get("id").and_then(|v| v.as_str()) {
            artifacts.push(format!("snapshot:{id}"));
        }
    }
    artifacts.sort();
    artifacts.dedup();
}

fn required_arg(args: &Value, key: &str) -> Result<String> {
    arg_string(args, key).ok_or_else(|| OsMiniError::Invalid(format!("missing {key}")))
}

fn arg_string(args: &Value, key: &str) -> Option<String> {
    match args.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    }
}

fn string_array(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn header_map(args: &Value) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(obj) = args.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
    }
    map
}

fn load_skill_wasm(kernel: &Kernel, session: &str, args: &Value) -> Result<Vec<u8>> {
    if let Some(wat) = arg_string(args, "wat") {
        return Ok(wat.into_bytes());
    }
    if let Some(hex_bytes) = arg_string(args, "wasm_hex") {
        return hex::decode(hex_bytes).map_err(|e| OsMiniError::Invalid(e.to_string()));
    }
    if let Some(path) = arg_string(args, "path") {
        return kernel.vfs_read(session, &path);
    }
    Err(OsMiniError::Invalid(
        "wasm_run requires wat, wasm_hex, or path".into(),
    ))
}

pub fn vars_from_json(value: &Value) -> Result<BTreeMap<String, Value>> {
    match value {
        Value::Null => Ok(BTreeMap::new()),
        Value::Object(map) => Ok(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
        _ => Err(OsMiniError::Invalid("vars must be a JSON object".into())),
    }
}

pub fn parse_var_flag(raw: &str) -> Result<(String, Value)> {
    let (key, value) = raw.split_once('=').ok_or_else(|| {
        OsMiniError::Invalid(format!("--var must look like key=value, got '{raw}'"))
    })?;
    if key.is_empty() {
        return Err(OsMiniError::Invalid("--var key is empty".into()));
    }
    Ok((key.to_string(), Value::String(value.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_skill() -> Skill {
        parse_skill_json(
            r#"{
              "name": "write-note",
              "description": "Write a note",
              "inputs": {
                "title": {"description": "Note title", "required": true},
                "body": {"description": "Note body", "required": false, "default": "hello"}
              },
              "steps": [
                {"id": "write", "action": "vfs_write", "path": "{{title}}.txt", "content": "{{body}}"}
              ]
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn rejects_path_traversal_names() {
        for name in ["../etc", "foo/bar", "foo\\bar", "foo..bar", "a/../b", ""] {
            assert!(validate_skill_name(name).is_err(), "{name}");
        }
        assert!(validate_skill_name("page-snapshot").is_ok());
        assert!(validate_skill_name("PageSnapshot").is_err());
    }

    #[test]
    fn parses_and_applies_defaults() {
        let skill = sample_skill();
        assert!(skill.snapshot_before);
        assert!(!skill.rollback_on_error);
        let mut vars = BTreeMap::new();
        vars.insert("title".into(), json!("notes"));
        let resolved = resolve_inputs(&skill, &vars).unwrap();
        assert_eq!(resolved["body"], json!("hello"));
    }

    #[test]
    fn substitutes_inputs_and_step_outputs() {
        let mut inputs = BTreeMap::new();
        inputs.insert("title".into(), json!("notes"));
        let mut steps = BTreeMap::new();
        steps.insert(
            "write".into(),
            json!({"stdout": "hello", "path": "notes.txt"}),
        );
        let value = json!({
            "path": "{{title}}.txt",
            "prev": "{{steps.write.stdout}}",
            "count": "{{steps.write.path}}"
        });
        let out = substitute_value(&value, &inputs, &steps, true).unwrap();
        assert_eq!(out["path"], json!("notes.txt"));
        assert_eq!(out["prev"], json!("hello"));
    }

    #[test]
    fn whole_template_keeps_typed_values() {
        let mut inputs = BTreeMap::new();
        inputs.insert("flag".into(), json!(true));
        let out = substitute_value(&json!("{{flag}}"), &inputs, &BTreeMap::new(), true).unwrap();
        assert_eq!(out, json!(true));
    }
}
