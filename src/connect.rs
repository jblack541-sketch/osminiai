use crate::{OsMiniError::Invalid, Result};
use axum::{http::StatusCode, Json};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(clap::Args, Debug, Default)]
pub struct Options {
    #[arg(required_unless_present_any=["all","list"])]
    agent: Option<String>,
    /// Apply to every detected agent
    #[arg(long,conflicts_with_all=["agent","list"])]
    all: bool,
    /// Show agent detection, connection status and config paths
    #[arg(long, conflicts_with = "agent")]
    list: bool,
    #[arg(long)]
    yes: bool,
    #[arg(long)]
    json: bool,
    /// Preview config and instruction changes without writing
    #[arg(long)]
    dry_run: bool,
    /// Also manage the marked agent usage instructions
    #[arg(long)]
    instructions: bool,
    /// Edit the current project instead of user settings
    #[arg(long, conflicts_with_all=["all","list"])]
    project: bool,
    /// Register a different OSminiAI executable
    #[arg(long)]
    binary: Option<PathBuf>,
}

struct Agent {
    name: &'static str,
    file: PathBuf,
    instructions: Option<PathBuf>,
    cli: Option<PathBuf>,
}

fn variable(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn is_windows_batch_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

fn agents() -> Result<Vec<Agent>> {
    let home = variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .or_else(env::home_dir)
        .ok_or_else(|| Invalid("Missing home directory".into()))?;
    let config = variable("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let app = if cfg!(windows) {
        variable("APPDATA").unwrap_or_else(|| home.join("AppData/Roaming"))
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        config.clone()
    };
    let claude = variable("CLAUDE_CONFIG_DIR");
    let codex = variable("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
    let gemini = variable("GEMINI_CLI_HOME")
        .unwrap_or_else(|| home.clone())
        .join(".gemini");
    let open = config.join("opencode");
    let path = env::var_os("PATH").unwrap_or_default();
    Ok([
        (
            "claude",
            claude.as_ref().unwrap_or(&home).join(".claude.json"),
            Some(
                claude
                    .unwrap_or_else(|| home.join(".claude"))
                    .join("CLAUDE.md"),
            ),
        ),
        (
            "codex",
            codex.join("config.toml"),
            Some(codex.join("AGENTS.md")),
        ),
        (
            "gemini",
            gemini.join("settings.json"),
            Some(gemini.join("GEMINI.md")),
        ),
        (
            "opencode",
            open.join(
                if open.join("opencode.json").exists() && !open.join("opencode.jsonc").exists() {
                    "opencode.json"
                } else {
                    "opencode.jsonc"
                },
            ),
            Some(open.join("AGENTS.md")),
        ),
        ("cursor", home.join(".cursor/mcp.json"), None),
        ("vscode", app.join("Code/User/mcp.json"), None),
        (
            "claude-desktop",
            app.join("Claude/claude_desktop_config.json"),
            None,
        ),
    ]
    .into_iter()
    .map(|(name, file, instructions)| {
        let cli = instructions.as_ref().and_then(|_| {
            env::split_paths(&path)
                .filter(|d| d.is_absolute())
                .flat_map(|d| {
                    let extensions: &[&str] = if cfg!(windows) {
                        &[".exe", ".cmd", ".bat"]
                    } else {
                        &[""]
                    };
                    extensions
                        .iter()
                        .map(move |ext| d.join(format!("{name}{ext}")))
                })
                .find(|p| p.is_file())
        });
        Agent {
            name,
            file,
            instructions,
            cli,
        }
    })
    .collect())
}

fn read(p: &Path) -> Result<String> {
    match fs::read_to_string(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        r => Ok(r?),
    }
}

fn backup(p: &Path) -> Result<Option<PathBuf>> {
    if p.exists() {
        let mut dest = p.as_os_str().to_owned();
        dest.push(format!(
            ".osminiai-backup-{}",
            chrono::Utc::now().format("%Y%m%d%H%M%S%f")
        ));
        let dest = PathBuf::from(dest);
        fs::copy(p, &dest)?;
        return Ok(Some(dest));
    }
    Ok(None)
}

fn write(p: &Path, text: &str) -> Result<()> {
    let path = if p.is_symlink() {
        fs::canonicalize(p)?
    } else {
        p.to_owned()
    };
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(text.as_bytes())?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

// --- JSONC parser & minimal text editor ---

#[derive(Debug, Clone)]
struct JsoncMember {
    key: String,
    key_start: usize,
    val_start: usize,
    val_end: usize,
    comma_after: Option<usize>,
    value: Value,
    object: Option<JsoncObject>,
}

#[derive(Debug, Clone)]
struct JsoncObject {
    open: usize,
    close: usize,
    members: Vec<JsoncMember>,
}

#[derive(Debug)]
struct JsoncDoc {
    value: Value,
    object: Option<JsoncObject>,
    comments: Vec<(usize, usize)>,
}

struct JsoncParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    comments: Vec<(usize, usize)>,
}

impl<'a> JsoncParser<'a> {
    fn new(src: &'a str) -> Self {
        let pos = if src.starts_with('\u{FEFF}') { 3 } else { 0 };
        Self {
            src,
            bytes: src.as_bytes(),
            pos,
            comments: Vec::new(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws_and_comments(&mut self) -> Result<()> {
        loop {
            while let Some(b) = self.peek() {
                if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.bytes[self.pos..].starts_with(b"//") {
                let start = self.pos;
                self.pos += 2;
                while let Some(b) = self.peek() {
                    if b == b'\n' {
                        break;
                    }
                    self.pos += 1;
                }
                self.comments.push((start, self.pos));
            } else if self.bytes[self.pos..].starts_with(b"/*") {
                let start = self.pos;
                self.pos += 2;
                let mut closed = false;
                while self.pos + 1 < self.bytes.len() {
                    if &self.bytes[self.pos..self.pos + 2] == b"*/" {
                        self.pos += 2;
                        closed = true;
                        break;
                    }
                    self.pos += 1;
                }
                if !closed {
                    return Err(Invalid("Unterminated block comment in JSONC".into()));
                }
                self.comments.push((start, self.pos));
            } else {
                break;
            }
        }
        Ok(())
    }

    fn parse_string(&mut self) -> Result<(String, usize, usize)> {
        let start = self.pos;
        if self.peek() != Some(b'"') {
            return Err(Invalid(format!(
                "Expected string at byte offset {}",
                self.pos
            )));
        }
        self.pos += 1;
        let mut escaped = false;
        while let Some(b) = self.peek() {
            self.pos += 1;
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                let raw = &self.src[start..self.pos];
                let decoded: String = serde_json::from_str(raw)
                    .map_err(|e| Invalid(format!("Invalid JSONC string: {e}")))?;
                return Ok((decoded, start, self.pos));
            }
        }
        Err(Invalid("Unterminated string in JSONC".into()))
    }

    fn parse_value(&mut self) -> Result<(Value, Option<JsoncObject>, usize, usize)> {
        self.skip_ws_and_comments()?;
        let start = self.pos;
        match self.peek() {
            Some(b'{') => {
                let (val, obj) = self.parse_object()?;
                let end = self.pos;
                Ok((val, Some(obj), start, end))
            }
            Some(b'[') => {
                let val = self.parse_array()?;
                let end = self.pos;
                Ok((val, None, start, end))
            }
            Some(b'"') => {
                let (s, s0, s1) = self.parse_string()?;
                Ok((Value::String(s), None, s0, s1))
            }
            Some(_) => {
                while let Some(b) = self.peek() {
                    if matches!(
                        b,
                        b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}' | b'/'
                    ) {
                        break;
                    }
                    self.pos += 1;
                }
                let end = self.pos;
                let token = &self.src[start..end];
                let val: Value = serde_json::from_str(token)
                    .map_err(|e| Invalid(format!("Invalid JSONC value `{token}`: {e}")))?;
                Ok((val, None, start, end))
            }
            None => Err(Invalid("Unexpected end of JSONC input".into())),
        }
    }

    fn parse_array(&mut self) -> Result<Value> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(Value::Array(items));
            }
            let (val, _, _, _) = self.parse_value()?;
            items.push(val);
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => {
                    return Err(Invalid(format!(
                        "Expected ',' or ']' in JSONC array at byte offset {}",
                        self.pos
                    )))
                }
            }
        }
    }

    fn parse_object(&mut self) -> Result<(Value, JsoncObject)> {
        let open = self.pos;
        self.pos += 1; // '{'
        let mut map = serde_json::Map::new();
        let mut members = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some(b'}') {
                let close = self.pos;
                self.pos += 1;
                return Ok((
                    Value::Object(map),
                    JsoncObject {
                        open,
                        close,
                        members,
                    },
                ));
            }
            let (key, key_start, _) = self.parse_string()?;
            self.skip_ws_and_comments()?;
            if self.peek() != Some(b':') {
                return Err(Invalid(format!(
                    "Expected ':' after key \"{key}\" in JSONC at byte offset {}",
                    self.pos
                )));
            }
            self.pos += 1;
            let (value, object, val_start, val_end) = self.parse_value()?;
            self.skip_ws_and_comments()?;
            let comma_after = if self.peek() == Some(b',') {
                let c = self.pos;
                self.pos += 1;
                Some(c)
            } else {
                None
            };
            map.insert(key.clone(), value.clone());
            members.push(JsoncMember {
                key,
                key_start,
                val_start,
                val_end,
                comma_after,
                value,
                object,
            });
            if comma_after.is_none() {
                self.skip_ws_and_comments()?;
                if self.peek() == Some(b'}') {
                    let close = self.pos;
                    self.pos += 1;
                    return Ok((
                        Value::Object(map),
                        JsoncObject {
                            open,
                            close,
                            members,
                        },
                    ));
                }
                return Err(Invalid(format!(
                    "Expected ',' or '}}' in JSONC object at byte offset {}",
                    self.pos
                )));
            }
        }
    }
}

fn parse_jsonc(raw: &str) -> Result<JsoncDoc> {
    let mut parser = JsoncParser::new(raw);
    let (value, object, _, _) = parser.parse_value()?;
    parser.skip_ws_and_comments()?;
    if parser.pos != parser.bytes.len() {
        return Err(Invalid(format!(
            "Unexpected trailing characters in JSONC at byte offset {}",
            parser.pos
        )));
    }
    Ok(JsoncDoc {
        value,
        object,
        comments: parser.comments,
    })
}

fn detect_eol(raw: &str) -> &'static str {
    if raw.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn line_indent(raw: &str, pos: usize) -> &str {
    let line_start = raw[..pos].rfind('\n').map_or(0, |i| i + 1);
    let prefix = &raw[line_start..pos];
    let ws_len = prefix
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count();
    &prefix[..ws_len]
}

fn starts_on_own_line(raw: &str, pos: usize) -> bool {
    let line_start = raw[..pos].rfind('\n').map_or(0, |i| i + 1);
    raw[line_start..pos]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

fn detect_indent_step(raw: &str, obj: &JsoncObject, fallback: &str) -> String {
    let obj_indent = line_indent(raw, obj.open);
    for m in &obj.members {
        if starts_on_own_line(raw, m.key_start) {
            let member_indent = line_indent(raw, m.key_start);
            if let Some(step) = member_indent.strip_prefix(obj_indent) {
                if !step.is_empty() {
                    return step.to_string();
                }
            }
            if !member_indent.is_empty() {
                return member_indent.to_string();
            }
        }
    }
    fallback.to_string()
}

fn format_json_indented(
    val: &Value,
    base_indent: &str,
    step: &str,
    eol: &str,
    single_line: bool,
) -> Result<String> {
    if single_line {
        return Ok(serde_json::to_string(val)?);
    }
    let pretty = serde_json::to_string_pretty(val)?;
    let mut out = String::new();
    for (idx, line) in pretty.lines().enumerate() {
        if idx > 0 {
            out.push_str(eol);
            let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
            let levels = leading_spaces / 2;
            let remainder = leading_spaces % 2;
            out.push_str(base_indent);
            for _ in 0..levels {
                out.push_str(step);
            }
            for _ in 0..remainder {
                out.push(' ');
            }
            out.push_str(&line[leading_spaces..]);
        } else {
            out.push_str(line);
        }
    }
    Ok(out)
}

fn apply_edits(raw: &str, edits: Vec<(usize, usize, String)>) -> String {
    let mut indexed: Vec<(usize, usize, usize, String)> = edits
        .into_iter()
        .enumerate()
        .map(|(i, (s, e, r))| (s, e, i, r))
        .collect();
    indexed.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| b.2.cmp(&a.2)));
    let mut out = raw.to_string();
    for (start, end, _, replacement) in indexed {
        out.replace_range(start..end, &replacement);
    }
    out
}

fn insert_jsonc_member(
    raw: &str,
    obj: &JsoncObject,
    root: &JsoncObject,
    member_key: &str,
    val: &Value,
    eol: &str,
) -> Result<String> {
    let file_multiline = raw.trim_end_matches(['\r', '\n']).contains('\n');
    let obj_multiline = raw[obj.open..obj.close].contains('\n');
    let obj_indent = if starts_on_own_line(raw, obj.close) {
        line_indent(raw, obj.close)
    } else {
        line_indent(raw, obj.open)
    };
    let root_step = detect_indent_step(raw, root, "  ");
    let step = detect_indent_step(raw, obj, &root_step);
    let entry_indent = obj
        .members
        .iter()
        .find(|m| starts_on_own_line(raw, m.key_start))
        .map(|m| line_indent(raw, m.key_start).to_string())
        .unwrap_or_else(|| format!("{obj_indent}{step}"));
    let key_json = serde_json::to_string(member_key)?;

    // Expand compact "{}" only when the file is multi-line or the entire file is just "{}".
    let single_line_insert = !file_multiline && !obj_multiline && raw.trim() != "{}";
    let mut formatted_val =
        format_json_indented(val, &entry_indent, &step, eol, single_line_insert)?;

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    if let Some(last) = obj.members.last() {
        if last.comma_after.is_none() {
            edits.push((last.val_end, last.val_end, ",".into()));
        } else {
            // Preserve the trailing comma convention through a later disconnect.
            formatted_val.push(',');
        }
    }

    if single_line_insert {
        let insertion = format!("{key_json}:{formatted_val}");
        edits.push((obj.close, obj.close, insertion));
    } else {
        let close_ws_start = obj.close
            - raw[..obj.close]
                .bytes()
                .rev()
                .take_while(|b| *b == b' ' || *b == b'\t')
                .count();
        let close_on_own_line =
            close_ws_start > obj.open + 1 && raw.as_bytes()[close_ws_start - 1] == b'\n';
        if close_on_own_line {
            let insertion = format!("{entry_indent}{key_json}: {formatted_val}{eol}");
            edits.push((close_ws_start, close_ws_start, insertion));
        } else {
            let insertion =
                format!("{eol}{entry_indent}{key_json}: {formatted_val}{eol}{obj_indent}");
            edits.push((obj.close, obj.close, insertion));
        }
    }

    Ok(apply_edits(raw, edits))
}

fn remove_jsonc_member(raw: &str, obj: &JsoncObject, idx: usize) -> String {
    let m = &obj.members[idx];
    let mut del_start = m.key_start;
    let mut del_end = m.comma_after.map_or(m.val_end, |c| c + 1);

    let line_start = raw[..del_start].rfind('\n').map_or(0, |i| i + 1);
    let alone_left = raw[line_start..del_start]
        .bytes()
        .all(|b| b == b' ' || b == b'\t');
    let after_ws = del_end
        + raw[del_end..]
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
    let eol_len = if raw[after_ws..].starts_with("\r\n") {
        2
    } else if raw[after_ws..].starts_with('\n') {
        1
    } else {
        0
    };

    if alone_left && eol_len > 0 {
        del_start = line_start;
        del_end = after_ws + eol_len;
    } else if !alone_left && m.comma_after.is_some() {
        del_end = after_ws;
    }

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    if m.comma_after.is_none() && idx > 0 {
        if let Some(prev_comma) = obj.members[idx - 1].comma_after {
            if !alone_left
                && prev_comma + 1 <= del_start
                && raw[prev_comma + 1..del_start]
                    .bytes()
                    .all(|b| b == b' ' || b == b'\t')
            {
                edits.push((prev_comma, del_end, String::new()));
                return apply_edits(raw, edits);
            }
            edits.push((prev_comma, prev_comma + 1, String::new()));
        }
    }
    edits.push((del_start, del_end, String::new()));
    apply_edits(raw, edits)
}

fn jsonc_merge(raw: &str, key: &str, after: Value, remove: bool) -> Result<Edit> {
    if raw.trim().is_empty() {
        if remove {
            return Ok(Edit {
                before: Value::Null,
                after: Value::Null,
                text: raw.to_string(),
            });
        }
        let doc = json!({ key: { "osminiai": after } });
        return Ok(Edit {
            before: Value::Null,
            after,
            text: serde_json::to_string_pretty(&doc)? + "\n",
        });
    }

    let parsed = parse_jsonc(raw).map_err(|e| {
        Invalid(format!(
            "Cannot safely edit JSONC config ({e}). Edit manually."
        ))
    })?;
    let root = parsed
        .object
        .as_ref()
        .ok_or_else(|| Invalid("Expected a top-level JSON object".into()))?;
    let key_matches: Vec<&JsoncMember> = root.members.iter().filter(|m| m.key == key).collect();
    if key_matches.len() > 1 {
        return Err(Invalid(format!(
            "Multiple \"{key}\" sections found in config; cannot safely edit automatically. Edit manually."
        )));
    }

    let eol = detect_eol(raw);
    let mut expected_doc = parsed.value.clone();

    let (before, final_after, edited_text) = if remove {
        let Some(servers_m) = key_matches.first() else {
            return Ok(Edit {
                before: Value::Null,
                after: Value::Null,
                text: raw.to_string(),
            });
        };
        let servers_obj = servers_m
            .object
            .as_ref()
            .ok_or_else(|| Invalid(format!("Expected a {key} object")))?;
        let osminiai_indices: Vec<usize> = servers_obj
            .members
            .iter()
            .enumerate()
            .filter_map(|(i, m)| (m.key == "osminiai").then_some(i))
            .collect();
        if osminiai_indices.len() > 1 {
            return Err(Invalid(
                "Multiple \"osminiai\" entries found in config; cannot safely edit automatically. Edit manually."
                    .into(),
            ));
        }
        let Some(&idx) = osminiai_indices.first() else {
            return Ok(Edit {
                before: Value::Null,
                after: Value::Null,
                text: raw.to_string(),
            });
        };
        let before = servers_obj.members[idx].value.clone();
        if let Some(map) = expected_doc
            .as_object_mut()
            .and_then(|o| o.get_mut(key))
            .and_then(Value::as_object_mut)
        {
            map.remove("osminiai");
        }
        let text = remove_jsonc_member(raw, servers_obj, idx);
        (before, Value::Null, text)
    } else if let Some(servers_m) = key_matches.first() {
        let servers_obj = servers_m
            .object
            .as_ref()
            .ok_or_else(|| Invalid(format!("Expected a {key} object")))?;
        let osminiai_matches: Vec<&JsoncMember> = servers_obj
            .members
            .iter()
            .filter(|m| m.key == "osminiai")
            .collect();
        if osminiai_matches.len() > 1 {
            return Err(Invalid(
                "Multiple \"osminiai\" entries found in config; cannot safely edit automatically. Edit manually."
                    .into(),
            ));
        }
        if let Some(map) = expected_doc
            .as_object_mut()
            .and_then(|o| o.get_mut(key))
            .and_then(Value::as_object_mut)
        {
            map.insert("osminiai".into(), after.clone());
        }
        if let Some(existing) = osminiai_matches.first() {
            let single_line = !raw[servers_obj.open..servers_obj.close].contains('\n');
            let entry_indent = line_indent(raw, existing.key_start);
            let root_step = detect_indent_step(raw, root, "  ");
            let step = detect_indent_step(raw, servers_obj, &root_step);
            let formatted = format_json_indented(&after, entry_indent, &step, eol, single_line)?;
            let text = apply_edits(raw, vec![(existing.val_start, existing.val_end, formatted)]);
            (existing.value.clone(), after, text)
        } else {
            let text = insert_jsonc_member(raw, servers_obj, root, "osminiai", &after, eol)?;
            (Value::Null, after, text)
        }
    } else {
        if let Some(root_map) = expected_doc.as_object_mut() {
            root_map.insert(key.into(), json!({ "osminiai": after }));
        }
        let wrapped = json!({ "osminiai": after });
        let text = insert_jsonc_member(raw, root, root, key, &wrapped, eol)?;
        (Value::Null, after, text)
    };

    // Self-check: re-parse the minimally edited text and verify semantic equivalence.
    let verified = parse_jsonc(&edited_text).map_err(|e| {
        Invalid(format!(
            "Cannot safely perform minimal JSONC edit ({e}). Edit manually."
        ))
    })?;
    if verified.value != expected_doc {
        return Err(Invalid(
            "Minimal JSONC edit verification failed; refusing to write. Edit manually.".into(),
        ));
    }

    Ok(Edit {
        before,
        after: final_after,
        text: edited_text,
    })
}

fn json_section_key(name: &str) -> &'static str {
    match name {
        "opencode" => "mcp",
        "vscode" => "servers",
        _ => "mcpServers",
    }
}

fn cli_preserved_data(name: &str, old_raw: &str, new_raw: &str) -> bool {
    if old_raw.trim().is_empty() {
        return if name == "codex" {
            new_raw.parse::<toml_edit::Document>().is_ok()
        } else {
            new_raw.trim().is_empty() || parse_jsonc(new_raw).is_ok()
        };
    }
    if name == "codex" {
        let Ok(old_doc) = old_raw.parse::<toml_edit::Document>() else {
            return false;
        };
        let Ok(new_doc) = new_raw.parse::<toml_edit::Document>() else {
            return false;
        };
        for (k, v) in old_doc.iter() {
            if k == "mcp_servers" {
                continue;
            }
            let Some(nv) = new_doc.get(k) else {
                return false;
            };
            if nv.to_string().trim() != v.to_string().trim() {
                return false;
            }
        }
        if let Some(old_servers) = old_doc.get("mcp_servers").and_then(|i| i.as_table()) {
            let new_servers = new_doc.get("mcp_servers").and_then(|i| i.as_table());
            for (k, v) in old_servers.iter() {
                if k == "osminiai" {
                    continue;
                }
                let Some(nv) = new_servers.and_then(|t| t.get(k)) else {
                    return false;
                };
                if nv.to_string().trim() != v.to_string().trim() {
                    return false;
                }
            }
        }
        let old_comments = old_raw
            .lines()
            .filter(|l| l.trim_start().starts_with('#'))
            .count();
        let new_comments = new_raw
            .lines()
            .filter(|l| l.trim_start().starts_with('#'))
            .count();
        if old_comments > 0 && new_comments < old_comments {
            return false;
        }
        return true;
    }

    let Ok(old_doc) = parse_jsonc(old_raw) else {
        return false;
    };
    let Ok(new_doc) = parse_jsonc(new_raw) else {
        return false;
    };
    let (Some(old_map), Some(new_map)) = (old_doc.value.as_object(), new_doc.value.as_object())
    else {
        return false;
    };
    let key = json_section_key(name);
    for (k, v) in old_map {
        if k == key {
            continue;
        }
        if new_map.get(k) != Some(v) {
            return false;
        }
    }
    if let Some(old_servers) = old_map.get(key).and_then(Value::as_object) {
        let new_servers = new_map.get(key).and_then(Value::as_object);
        for (k, v) in old_servers {
            if k == "osminiai" {
                continue;
            }
            if new_servers.and_then(|m| m.get(k)) != Some(v) {
                return false;
            }
        }
    }
    // Count comments outside any existing "osminiai" value span so removing/replacing
    // osminiai doesn't false-positive on comments inside the old osminiai object.
    let osminiai_span = old_doc
        .object
        .as_ref()
        .and_then(|r| r.members.iter().find(|m| m.key == key))
        .and_then(|m| m.object.as_ref())
        .and_then(|s| s.members.iter().find(|m| m.key == "osminiai"))
        .map(|m| (m.val_start, m.val_end));
    let preserved_comments = old_doc
        .comments
        .iter()
        .filter(|&&(s, e)| {
            osminiai_span.map_or(true, |(os, oe)| !(s >= os && e <= oe))
        })
        .count();
    if preserved_comments > 0 && new_doc.comments.len() < preserved_comments {
        return false;
    }
    true
}

struct Edit {
    before: Value,
    after: Value,
    text: String,
}

fn merge(name: &str, raw: &str, bin: &str, remove: bool) -> Result<Edit> {
    let mut after = json!({"command":bin,"args":["mcp"]});
    if name == "codex" {
        let mut doc = raw
            .parse::<toml_edit::Document>()
            .map_err(|e| Invalid(e.to_string()))?;
        let mut before = Value::Null;
        if !remove || doc.contains_key("mcp_servers") {
            if !doc.contains_key("mcp_servers") {
                let mut t = toml_edit::Table::new();
                t.set_implicit(true);
                doc["mcp_servers"] = toml_edit::Item::Table(t);
            }
            let servers = doc["mcp_servers"]
                .as_table_mut()
                .ok_or_else(|| Invalid("Expected [mcp_servers] table".into()))?;
            if let Some(old) = servers.remove("osminiai") {
                before = json!({
                    "command": old.get("command").and_then(|i| i.as_str()),
                    "args": old.get("args").and_then(|i| i.as_array()).map(|a| a.iter().map(|v| v.as_str()).collect::<Vec<_>>())
                });
            }
            if !remove {
                let mut t = toml_edit::Table::new();
                t["command"] = toml_edit::value(bin);
                let mut args = toml_edit::Array::new();
                args.push("mcp");
                t["args"] = toml_edit::value(args);
                servers.insert("osminiai", toml_edit::Item::Table(t));
            }
        }
        if remove {
            after = Value::Null
        }
        return Ok(Edit {
            before,
            after,
            text: doc.to_string(),
        });
    }
    let key = match name {
        "opencode" => {
            after = json!({"type":"local","command":[bin,"mcp"],"enabled":true});
            "mcp"
        }
        "vscode" => {
            after["type"] = json!("stdio");
            "servers"
        }
        "claude" => {
            after["type"] = json!("stdio");
            after["env"] = json!({});
            "mcpServers"
        }
        _ => "mcpServers",
    };
    jsonc_merge(raw, key, after, remove)
}

fn block(text: &str, remove: bool) -> Result<String> {
    let start = "<!-- osminiai:instructions:start ";
    let end = "<!-- osminiai:instructions:end -->";
    let version = env!("CARGO_PKG_VERSION");
    let team = crate::companion::team::INSTRUCTIONS;
    let content = if remove {
        String::new()
    } else {
        format!(
            "{start}v{version} -->\n\
## OSminiAI Quick Guide (v{version})\n\
\n\
### Use OSminiAI first\n\
**Use OSminiAI's built-in features whenever they can do the job** (browser, workspace, snapshots, skills, portable tools, Team) instead of separate tools. For signed-in websites, offer **Keep logins** during setup; it is off by default and needs the owner's OK (`osminiai host keep-login <session>`; remove with `osminiai host forget-logins <session>`; anyone using that session can act as the signed-in user). If OSminiAI cannot do a job, use another tool and say why. Linux ARM64 includes the bundled OSminiBrowser and VROOOM. Blender has no official Linux ARM64 build, so run heavy Blender renders on the person's own PC with Blender installed.\n\
\n\
### Full Guide\n\
- Read MCP resource `osminiai://guide`, invoke MCP prompt `osminiai_guide`, or run `osminiai guide` (add `--format json` for JSON). For when and how to use each capability, read https://osminiai.org/agents.md.\n\
### Team\n{team}\n\
### Typical Workflow (MCP Tools)\n\
- **Inspect:** call `kernel_info` and `vfs_list`, then read or locate files with `vfs_read` and `vfs_search`.\n\
- **Edit & undo:** take a checkpoint with `snapshot_create` before risky or multi-file edits, write with `vfs_write`, review with `snapshot_diff`, and undo with `snapshot_rollback`.\n\
- **Skills:** list and run saved multi-step recipes with `skills_list` and `skills_run`.\n\
- **Adapters & commands:** check available adapters with `adapters_list`, then use browser tools (`headless_browser_observe`, `headless_browser_interact`, `headless_browser_screenshot`), Blender tools (`headless_blender_render`, `headless_blender_python`), custom CLIs (`headless_custom_run`), or policy-gated shell runs (`native_run`).\n\
### CLI Equivalents\n\
- `osminiai guide` (`--format json`) — full versioned CLI, MCP tool, and adapter reference.\n\
- `osminiai connect --list` — view detected agents, connection status, and config paths.\n\
### Safety\n\
- Stay inside the OSminiAI workspace, snapshot with `snapshot_create` before risky or multi-file edits, and ask the user before changing anything outside the workspace.\n\
{end}"
        )
    };
    match (text.find(start), text.find(end)) {
        (Some(a), Some(b)) if b > a => Ok(format!(
            "{}{}{}",
            &text[..a],
            content,
            &text[b + end.len()..]
        )),
        (None, None) => Ok(format!(
            "{text}{}{content}",
            if remove || text.is_empty() || text.ends_with('\n') {
                ""
            } else {
                "\n"
            }
        )),
        _ => Err(Invalid("Incomplete OSminiAI instructions markers".into())),
    }
}

impl Agent {
    fn detected(&self) -> bool {
        self.cli.is_some()
            || self.file.exists()
            || self
                .instructions
                .as_ref()
                .unwrap_or(&self.file)
                .parent()
                .is_some_and(Path::is_dir)
    }

    fn usable_cli(&self, remove: bool) -> Option<&PathBuf> {
        self.cli.as_ref().filter(|cmd| {
            !(remove && self.name == "opencode")
                && !(cfg!(windows) && is_windows_batch_shim(cmd))
        })
    }

    fn edit(&self, bin: &str, remove: bool) -> Result<Edit> {
        merge(self.name, &read(&self.file)?, bin, remove)
    }

    fn status(&self) -> Value {
        let edit = self.edit("", true);
        json!({
            "agent": self.name,
            "config": self.file,
            "detected": self.detected(),
            "connected": edit.as_ref().is_ok_and(|e| !e.before.is_null()),
            "method": if self.usable_cli(false).is_some() { "cli" } else { "file" },
            "error": edit.err().map(|e| e.to_string())
        })
    }

    fn is_desired(e: &Edit, remove: bool) -> bool {
        e.before == e.after
            || (!remove
                && e.before["command"] == e.after["command"]
                && e.before["args"] == e.after["args"])
    }

    fn change(&self, o: &Options, bin: &str, remove: bool) -> Result<String> {
        let old_raw = read(&self.file)?;
        let e = merge(self.name, &old_raw, bin, remove)?;
        let mut args = vec!["mcp", if remove { "remove" } else { "add" }];
        if matches!(self.name, "claude" | "gemini") {
            args.extend(["-s", "user"]);
        }
        args.push("osminiai");
        if !remove {
            if self.name != "gemini" {
                args.push("--")
            }
            args.extend([bin, "mcp"]);
        }
        let cli = self.usable_cli(remove);
        let mut msg = format!("{} ({}) ", self.name, self.file.display());
        if Self::is_desired(&e, remove) {
            msg.push_str(if remove {
                "already disconnected"
            } else {
                "already connected"
            });
        } else if o.dry_run {
            msg.push_str(&format!("{} -> {} ", e.before, e.after));
            if let Some(cmd) = cli {
                msg.push_str(&format!("{} {:?}", cmd.display(), args));
            }
        } else {
            let _backup = backup(&self.file)?;
            let mut need_direct_write = true;
            if let Some(cmd) = cli {
                // Command inherits the current process environment (HOME, XDG_CONFIG_HOME,
                // CODEX_HOME, CLAUDE_CONFIG_DIR, GEMINI_CLI_HOME, USERPROFILE, APPDATA, etc.).
                let mut c = Command::new(cmd);
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    c.creation_flags(0x08000000);
                }
                let _ = c
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let after_cli_raw = read(&self.file)?;
                if cli_preserved_data(self.name, &old_raw, &after_cli_raw) {
                    if let Ok(latest) = merge(self.name, &after_cli_raw, bin, remove) {
                        if Self::is_desired(&latest, remove) {
                            need_direct_write = false;
                        }
                    }
                }
            }
            if need_direct_write {
                // Apply our safe minimal edit directly to the original pre-CLI content
                // so any comment/data loss from the agent CLI is never kept, while the
                // timestamped backup remains on disk.
                write(&self.file, &e.text)?;
            }
            msg.push_str(if remove { "disconnected" } else { "connected" });
        }
        if o.instructions {
            if let Some(p) = &self.instructions {
                let old = read(p)?;
                let new = block(&old, remove)?;
                if new != old {
                    msg.push_str(&format!(
                        " | {} instructions in {}",
                        if remove { "remove" } else { "add/update" },
                        p.display()
                    ));
                    if !o.dry_run {
                        backup(p)?;
                        write(p, &new)?;
                    }
                }
            }
        }
        Ok(msg)
    }
}

fn execute(o: Options, remove: bool) -> Result<String> {
    static LOCK: parking_lot::Mutex<()> = parking_lot::const_mutex(());
    let _guard = LOCK.lock();
    let mut agents = agents()?;
    if o.project {
        let cwd = env::current_dir()?;
        let (config, instructions) = match o.agent.as_deref() {
            Some("claude") => (".mcp.json", Some("CLAUDE.md")),
            Some("cursor") => (".cursor/mcp.json", None),
            Some("vscode") => (".vscode/mcp.json", None),
            Some("gemini") => (".gemini/settings.json", Some("GEMINI.md")),
            _ => {
                return Err(Invalid(
                    "Project scope supports claude, cursor, vscode and gemini".into(),
                ))
            }
        };
        for a in &mut agents {
            if Some(a.name) == o.agent.as_deref() {
                a.file = cwd.join(config);
                a.instructions = instructions.map(|p| cwd.join(p));
                a.cli = None;
            }
        }
    }
    if o.list {
        let rows = agents.iter().map(Agent::status).collect::<Vec<_>>();
        if o.json {
            return Ok(serde_json::to_string_pretty(&rows)?);
        }
        return Ok(rows
            .iter()
            .map(|r| {
                format!(
                    "{} detected={} connected={} {} {} {}",
                    r["agent"].as_str().unwrap(),
                    r["detected"],
                    r["connected"],
                    r["method"].as_str().unwrap(),
                    r["config"].as_str().unwrap_or_default(),
                    r["error"].as_str().unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n"));
    }
    let mut bin = match &o.binary {
        Some(p) => std::path::absolute(p)?,
        None => env::current_exe()?,
    };
    if o.binary.is_none() {
        if !cfg!(windows) {
            bin = bin.canonicalize()?;
        }
        if bin
            .file_stem()
            .is_some_and(|s| s == "OSminiAI-Desktop" || s == "osminiai-desktop")
        {
            bin.set_file_name(format!("osminiai{}", env::consts::EXE_SUFFIX));
        }
    }
    let mut lines = vec![];
    let mut failed = false;
    for a in agents {
        if o.all && a.detected() || o.agent.as_deref() == Some(a.name) {
            lines.push(
                a.change(&o, &bin.to_string_lossy(), remove)
                    .unwrap_or_else(|e| {
                        failed = true;
                        format!("{} ({}): {e}", a.name, a.file.display())
                    }),
            );
        }
    }
    if lines.is_empty() {
        if o.all {
            return Ok("No agents detected".into());
        }
        return Err(Invalid("Unknown agent. Run osminiai connect --list".into()));
    }
    if failed {
        return Err(Invalid(lines.join("\n")));
    }
    Ok(lines.join("\n"))
}

/// Add OSminiAI to one agent client's MCP config, keeping everything already in the file.
/// Used by `osminiai connect` formats and by the server guides. Never overwrites a file it
/// cannot read or parse; writes atomically and keeps a backup of the old file.
/// Returns a short status, or None when the client is not present.
pub(crate) fn add_mcp_for_guides(client: &str, path: &Path, bin: &Path, present: bool) -> Result<Option<String>> {
    if !path.exists() && !present {
        return Ok(None);
    }
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Ok(Some(format!("skipped: could not read {} ({e}); file left unchanged", path.display()))),
    };
    if !raw.trim().is_empty() {
        let parsed = if client == "codex" {
            raw.parse::<toml_edit::Document>().map(|_| ()).map_err(|e| e.to_string())
        } else {
            parse_jsonc(&raw).map(|_| ()).map_err(|e| e.to_string())
        };
        if let Err(e) = parsed {
            return Ok(Some(format!("skipped: {} is not valid {} ({e}); file left unchanged", path.display(), if client == "codex" { "TOML" } else { "JSON" })));
        }
        // Already connected? Leave the file alone.
        let has = if client == "codex" {
            raw.parse::<toml_edit::Document>().ok().map(|d| d.get("mcp_servers").and_then(|s| s.get("osminiai")).is_some()).unwrap_or(false)
        } else {
            let key = json_section_key(client);
            parse_jsonc(&raw).ok().map(|d| d.value[key]["osminiai"].is_object()).unwrap_or(false)
        };
        if has {
            return Ok(Some("already connected".into()));
        }
    }
    let edit = match merge(client, &raw, &bin.to_string_lossy(), false) {
        Ok(e) => e,
        Err(e) => return Ok(Some(format!("skipped: could not add OSminiAI to {} ({e}); file left unchanged", path.display()))),
    };
    if edit.text == raw {
        return Ok(Some("unchanged".into()));
    }
    let saved = backup(path)?;
    write(path, &edit.text)?;
    Ok(Some(match saved {
        Some(b) => format!("added (backup: {})", b.display()),
        None => "added".into(),
    }))
}

pub fn run(o: Options, remove: bool) -> Result<()> {
    let machine = o.json && !o.list;
    let message = execute(o, remove)?;
    if machine {
        println!("{}", json!({"ok":true,"message":message}));
    } else {
        println!("{message}");
    }
    Ok(())
}

pub(crate) async fn list() -> Json<Value> {
    Json(json!(agents()
        .unwrap_or_default()
        .iter()
        .map(Agent::status)
        .collect::<Vec<_>>()))
}

type Response = std::result::Result<Json<Value>, (StatusCode, String)>;

async fn post(input: Value, remove: bool) -> Response {
    let name = input["agent"].as_str().unwrap_or_default().to_owned();
    let o = Options {
        all: name == "all",
        agent: Some(name),
        instructions: input["instructions"] == true,
        ..Default::default()
    };
    tokio::task::spawn_blocking(move || execute(o, remove))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(|message| Json(json!({"message":message})))
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))
}

pub(crate) async fn connect(Json(v): Json<Value>) -> Response {
    post(v, false).await
}

pub(crate) async fn disconnect(Json(v): Json<Value>) -> Response {
    post(v, true).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_preserves_other_entries() {
        for (name, raw) in [
            ("cursor", r#"{"other":1,"mcpServers":{"keep":{}}}"#),
            ("codex", "# other\n[mcp_servers.keep]\nargs=[]\n"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let file = tmp.path().join("config");
            fs::write(&file, raw).unwrap();
            let a = Agent {
                name,
                file,
                instructions: None,
                cli: None,
            };
            let o = Options::default();
            a.change(&o, "/bin/example", false).unwrap();
            assert!(a
                .change(&o, "/bin/example", false)
                .unwrap()
                .contains("already connected"));
            assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
            let backup = fs::read_dir(tmp.path())
                .unwrap()
                .flatten()
                .find(|e| e.path() != a.file)
                .unwrap();
            assert_eq!(read(&backup.path()).unwrap(), raw);
            a.change(&o, "/bin/example", true).unwrap();
            let final_text = read(&a.file).unwrap();
            assert!(
                final_text.contains("keep")
                    && final_text.contains("other")
                    && !final_text.contains("osminiai")
            );
        }
    }

    #[test]
    fn disconnect_preserves_trailing_comma_style() {
        for raw in [r#"{"servers":{"keep":{},}}"#, r#"{"servers":{"keep":{}}}"#] {
            let added = merge("vscode", raw, "/bin/osminiai", false).unwrap();
            let removed = merge("vscode", &added.text, "", true).unwrap();
            assert_eq!(removed.text, raw);
        }
    }

    #[test]
    fn jsonc_preserves_comments_and_trailing_commas() {
        let raw = r#"{
  // OpenCode user settings
  "$schema": "https://opencode.ai/config.json",
  /* multi-line
     block comment */
  "mcp": {
    // Keep existing server with URL containing //
    "existing": {
      "type": "local",
      "command": ["http://localhost:9000", "serve",], // trailing comma in array
    }, // trailing comma in object
  },
}
"#;
        // Insert osminiai
        let added = merge("opencode", raw, "/opt/osminiai", false).unwrap();
        assert!(added.before.is_null());
        assert!(added.text.contains("// OpenCode user settings"));
        assert!(added.text.contains("/* multi-line\n     block comment */"));
        assert!(added.text.contains("// Keep existing server with URL containing //"));
        assert!(added.text.contains("http://localhost:9000"));
        assert!(added.text.contains("// trailing comma in object"));
        let parsed = parse_jsonc(&added.text).unwrap();
        assert_eq!(
            parsed.value["mcp"]["osminiai"],
            json!({"type": "local", "command": ["/opt/osminiai", "mcp"], "enabled": true})
        );
        assert_eq!(
            parsed.value["mcp"]["existing"]["command"],
            json!(["http://localhost:9000", "serve"])
        );

        // Update existing osminiai in place
        let updated = merge("opencode", &added.text, "/usr/local/bin/osminiai", false).unwrap();
        assert_eq!(
            updated.before,
            json!({"type": "local", "command": ["/opt/osminiai", "mcp"], "enabled": true})
        );
        assert!(updated.text.contains("// OpenCode user settings"));
        assert!(updated.text.contains("// trailing comma in object"));
        let parsed2 = parse_jsonc(&updated.text).unwrap();
        assert_eq!(
            parsed2.value["mcp"]["osminiai"]["command"],
            json!(["/usr/local/bin/osminiai", "mcp"])
        );

        // Remove osminiai while keeping all user comments and other servers
        let removed = merge("opencode", &updated.text, "", true).unwrap();
        assert!(removed.after.is_null());
        assert!(removed.text.contains("// OpenCode user settings"));
        assert!(removed.text.contains("/* multi-line\n     block comment */"));
        assert!(removed.text.contains("// Keep existing server with URL containing //"));
        assert!(!removed.text.contains("\"osminiai\""));
        let parsed3 = parse_jsonc(&removed.text).unwrap();
        assert!(parsed3.value["mcp"].get("osminiai").is_none());
        assert!(parsed3.value["mcp"].get("existing").is_some());
    }

    #[test]
    fn jsonc_creates_missing_section_and_handles_vscode_comments() {
        // Object with only a comment inside
        let only_comment = "{//comment\n}";
        let added = merge("opencode", only_comment, "/bin/osminiai", false).unwrap();
        assert!(added.text.contains("//comment"));
        let parsed = parse_jsonc(&added.text).unwrap();
        assert_eq!(
            parsed.value["mcp"]["osminiai"]["command"],
            json!(["/bin/osminiai", "mcp"])
        );

        // VS Code mcp.json without "servers" key yet, with comments and no trailing comma
        let vscode_raw = "{\n  // User inputs\n  \"inputs\": [] // inline comment\n}\n";
        let added_vs = merge("vscode", vscode_raw, "/bin/osminiai", false).unwrap();
        assert!(added_vs.text.contains("// User inputs"));
        assert!(added_vs.text.contains("// inline comment"));
        let parsed_vs = parse_jsonc(&added_vs.text).unwrap();
        assert_eq!(parsed_vs.value["inputs"], json!([]));
        assert_eq!(
            parsed_vs.value["servers"]["osminiai"],
            json!({"type": "stdio", "command": "/bin/osminiai", "args": ["mcp"]})
        );

        // Removing the last entry when previous entry has inline comment & no trailing comma
        let remove_last = r#"{
  "servers": {
    "keep": { "type": "stdio", "command": "x" }, // keep comment
    // comment before osminiai
    "osminiai": { "type": "stdio", "command": "/bin/osminiai", "args": ["mcp"] }
  }
}
"#;
        let removed_vs = merge("vscode", remove_last, "", true).unwrap();
        assert!(removed_vs.text.contains("// keep comment"));
        assert!(removed_vs.text.contains("// comment before osminiai"));
        assert!(!removed_vs.text.contains("\"osminiai\""));
        let parsed_rem = parse_jsonc(&removed_vs.text).unwrap();
        assert!(parsed_rem.value["servers"]["keep"].is_object());
        assert!(parsed_rem.value["servers"].get("osminiai").is_none());

        // Invalid JSONC falls back to a clear error
        assert!(merge("opencode", "{//unclosed", "x", false).is_err());
        assert!(merge("vscode", "not json", "x", false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn cli_data_loss_is_rejected_and_env_is_inherited() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("opencode.jsonc");
        let original = "{\n  // Important user comment\n  \"theme\": \"dark\",\n  \"mcp\": {\n    \"keep\": { \"type\": \"local\", \"command\": [\"keep\"] }\n  }\n}\n";
        fs::write(&cfg, original).unwrap();

        let env_marker = tmp.path().join("seen-env");
        let fake_cli = tmp.path().join("opencode");
        // Fake CLI records HOME (verifying inherited env) and destructively overwrites config without comments/keep.
        fs::write(
            &fake_cli,
            format!(
                "#!/bin/sh\nprintf '%s' \"$HOME\" > '{}'\nprintf '{{\"mcp\":{{\"osminiai\":{{\"type\":\"local\",\"command\":[\"/bin/osminiai\",\"mcp\"]}}}}}}\\n' > '{}'\n",
                env_marker.display(),
                cfg.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o755)).unwrap();

        let agent = Agent {
            name: "opencode",
            file: cfg.clone(),
            instructions: None,
            cli: Some(fake_cli),
        };
        agent
            .change(&Options::default(), "/bin/osminiai", false)
            .unwrap();

        // CLI ran with inherited HOME
        assert_eq!(
            fs::read_to_string(&env_marker).unwrap(),
            env::var("HOME").unwrap_or_default()
        );
        // Backup exists and preserves original
        let backups: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("opencode.jsonc.osminiai-backup-")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(backups[0].path()).unwrap(), original);

        // Final file recovered from destructive CLI rewrite: comments, theme, keep, and osminiai are all present
        let final_raw = fs::read_to_string(&cfg).unwrap();
        assert!(final_raw.contains("// Important user comment"));
        let parsed = parse_jsonc(&final_raw).unwrap();
        assert_eq!(parsed.value["theme"], json!("dark"));
        assert!(parsed.value["mcp"]["keep"].is_object());
        assert_eq!(
            parsed.value["mcp"]["osminiai"]["command"],
            json!(["/bin/osminiai", "mcp"])
        );
    }

    #[test]
    fn windows_batch_shim_detection() {
        assert!(is_windows_batch_shim(Path::new("C:\\npm\\claude.cmd")));
        assert!(is_windows_batch_shim(Path::new("C:\\npm\\codex.BAT")));
        assert!(!is_windows_batch_shim(Path::new("C:\\bin\\claude.exe")));
        assert!(!is_windows_batch_shim(Path::new("/usr/bin/claude")));
    }

    #[test]
    fn instruction_roundtrip_and_contents() {
        let s = block("prefix\n", false).unwrap() + "\nsuffix";
        let only_block = block("", false).unwrap();
        assert!(
            only_block.lines().count() <= 25,
            "instructions block should stay concise (<= 25 lines), got {}",
            only_block.lines().count()
        );
        assert!(s.contains(&format!(
            "<!-- osminiai:instructions:start v{} -->",
            env!("CARGO_PKG_VERSION")
        )));
        assert!(s.contains("<!-- osminiai:instructions:end -->"));
        for required in [
            env!("CARGO_PKG_VERSION"),
            "osminiai://guide",
            "osminiai_guide",
            "osminiai guide",
            "--format json",
            "osminiai connect --list",
            "Use OSminiAI first",
            "keep-login",
            "ARM64",
            "workspace",
            "snapshot",
            "skills",
            "ask the user",
        ] {
            assert!(
                only_block.contains(required),
                "instructions block missing `{required}`"
            );
        }

        // Verify every MCP tool name mentioned in the instructions block exists in tool_catalog().
        let catalog_names: std::collections::HashSet<String> = crate::mcp::tool_catalog()
            .into_iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        let expected_tools = [
            "kernel_info",
            "vfs_list",
            "vfs_read",
            "vfs_search",
            "vfs_write",
            "snapshot_create",
            "snapshot_diff",
            "snapshot_rollback",
            "skills_list",
            "skills_run",
            "adapters_list",
            "headless_browser_observe",
            "headless_browser_interact",
            "headless_browser_screenshot",
            "headless_blender_render",
            "headless_blender_python",
            "headless_custom_run",
            "native_run",
        ];
        for tool in expected_tools {
            assert!(
                only_block.contains(&format!("`{tool}`")),
                "instructions block missing tool `{tool}`"
            );
            assert!(
                catalog_names.contains(tool),
                "tool `{tool}` mentioned in instructions block does not exist in tool_catalog()"
            );
        }

        let old = s.replace(env!("CARGO_PKG_VERSION"), "0.1.0");
        assert_eq!(block(&old, false).unwrap(), s);
        assert_eq!(block(&s, true).unwrap(), "prefix\n\nsuffix");
    }

    #[test]
    fn guides_add_mcp_per_client_without_losing_settings() {
        let dir = tempfile::tempdir().unwrap();
        let bin = Path::new("/opt/osminiai/bin/osminiai");
        // OpenCode JSONC with comments: right format, comments kept, backup kept.
        let oc = dir.path().join("opencode.jsonc");
        let raw = "{\n  // my settings\n  \"theme\": \"dark\",\n  \"mcp\": {\n    /* keep */ \"other\": {\"type\": \"local\", \"command\": [\"x\"]}\n  }\n}\n";
        fs::write(&oc, raw).unwrap();
        let s = add_mcp_for_guides("opencode", &oc, bin, false).unwrap().unwrap();
        assert!(s.starts_with("added"), "{s}");
        let new = fs::read_to_string(&oc).unwrap();
        assert!(new.contains("// my settings") && new.contains("/* keep */") && new.contains("\"theme\": \"dark\""));
        let v = parse_jsonc(&new).unwrap().value;
        assert_eq!(v["mcp"]["osminiai"], json!({"type":"local","command":["/opt/osminiai/bin/osminiai","mcp"],"enabled":true}));
        assert!(fs::read_dir(dir.path()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("opencode.jsonc.osminiai-backup-")));
        assert_eq!(add_mcp_for_guides("opencode", &oc, bin, false).unwrap().unwrap(), "already connected");

        // Gemini JSONC with comments.
        let g = dir.path().join("settings.json");
        fs::write(&g, "{\n  // gemini\n  \"theme\": \"Default\"\n}\n").unwrap();
        add_mcp_for_guides("gemini", &g, bin, false).unwrap();
        let gt = fs::read_to_string(&g).unwrap();
        assert!(gt.contains("// gemini"));
        assert_eq!(parse_jsonc(&gt).unwrap().value["mcpServers"]["osminiai"]["args"], json!(["mcp"]));

        // Claude and Cursor plain JSON keep other servers.
        for client in ["claude", "cursor"] {
            let p = dir.path().join(format!("{client}.json"));
            fs::write(&p, r#"{"mcpServers":{"keep":{"command":"k"}},"other":1}"#).unwrap();
            add_mcp_for_guides(client, &p, bin, false).unwrap();
            let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
            assert_eq!(v["mcpServers"]["keep"]["command"], "k");
            assert_eq!(v["other"], 1);
            assert_eq!(v["mcpServers"]["osminiai"]["command"], "/opt/osminiai/bin/osminiai");
        }

        // Codex TOML keeps comments and other tables.
        let cx = dir.path().join("config.toml");
        fs::write(&cx, "# codex settings\nmodel = \"gpt\"\n\n[mcp_servers.keep]\ncommand = \"k\"\n").unwrap();
        add_mcp_for_guides("codex", &cx, bin, false).unwrap();
        let ct = fs::read_to_string(&cx).unwrap();
        assert!(ct.contains("# codex settings") && ct.contains("[mcp_servers.keep]"));
        assert!(ct.contains("[mcp_servers.osminiai]"));

        // Codex inline table: either added safely or skipped, never lost.
        let ci = dir.path().join("inline.toml");
        let inline = "mcp_servers = { keep = { command = \"k\" } }\n";
        fs::write(&ci, inline).unwrap();
        add_mcp_for_guides("codex", &ci, bin, false).unwrap();
        let it = fs::read_to_string(&ci).unwrap();
        let doc = it.parse::<toml_edit::Document>().unwrap();
        assert!(doc["mcp_servers"].get("keep").is_some(), "{it}");
    }

    #[test]
    fn guides_never_overwrite_unreadable_or_broken_mcp_configs() {
        let dir = tempfile::tempdir().unwrap();
        let bin = Path::new("/opt/osminiai/bin/osminiai");
        for (client, name, body) in [
            ("gemini", "broken.json", "{\"theme\": "),
            ("opencode", "broken.jsonc", "{ // c\n \"mcp\": [ }"),
            ("codex", "dup.toml", "[mcp_servers.a]\ncommand=\"a\"\n[mcp_servers.a]\ncommand=\"b\"\n"),
            ("codex", "bad.toml", "x = [\n"),
        ] {
            let p = dir.path().join(name);
            fs::write(&p, body).unwrap();
            let s = add_mcp_for_guides(client, &p, bin, false).unwrap().unwrap();
            assert!(s.starts_with("skipped"), "{name}: {s}");
            assert_eq!(fs::read_to_string(&p).unwrap(), body, "{name} changed");
        }
        // Not valid UTF-8: unreadable as text, left unchanged.
        let p = dir.path().join("latin.json");
        fs::write(&p, [b'{', 0xff, b'}']).unwrap();
        let s = add_mcp_for_guides("cursor", &p, bin, false).unwrap().unwrap();
        assert!(s.starts_with("skipped"), "{s}");
        assert_eq!(fs::read(&p).unwrap(), vec![b'{', 0xff, b'}']);
        // Absent client: nothing created.
        let p = dir.path().join("absent/mcp.json");
        assert!(add_mcp_for_guides("cursor", &p, bin, false).unwrap().is_none());
        assert!(!p.exists());
    }
}
