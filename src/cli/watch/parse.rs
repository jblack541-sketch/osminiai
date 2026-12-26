use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Kind {
    Step,
    Thinking,
    Said,
    Error,
}
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Update {
    pub kind: Kind,
    pub text: String,
}
impl Update {
    pub fn key(&self) -> String {
        self.text
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    }
}

fn clean(raw: &str) -> String {
    let mut chars = raw.chars().peekable();
    let mut plain = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    chars.find(|c| ('@'..='~').contains(c));
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            ']' if chars.peek() == Some(&'(') && plain.contains('[') => {
                plain.remove(plain.rfind('[').unwrap());
                chars.find(|c| *c == ')');
            }
            '`' => {}
            _ => plain.push(c),
        }
    }
    let plain = plain.replace("**", "").replace("__", "");
    let mut text = String::new();
    for line in plain.lines() {
        let line = line.trim_start_matches([' ', '\t', '#', '>']);
        let line = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
            .or_else(|| {
                let (number, rest) = line.split_once(". ")?;
                number.parse::<u32>().ok().map(|_| rest)
            })
            .unwrap_or(line);
        for word in line.split_whitespace() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(word);
            if text.chars().count() > 120 {
                let prefix: String = text.chars().take(119).collect();
                return format!(
                    "{}…",
                    prefix.rsplit_once(' ').map_or(prefix.as_str(), |(s, _)| s)
                );
            }
            if word.ends_with(['.', '!', '?', '。']) {
                return text;
            }
        }
    }
    text
}

pub(super) fn line(raw: &str) -> Option<Update> {
    use Kind::*;
    let make = |kind, text: &str| {
        let text = clean(text);
        (!text.is_empty()).then_some(Update { kind, text })
    };
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return make(Said, raw);
    };
    let event = root.get("msg").filter(|v| v.is_object()).unwrap_or(&root);
    let ty = event["type"].as_str()?;
    if ty == "assistant" {
        let blocks = event["message"]["content"].as_array()?;
        return blocks.iter().rev().find_map(|b| match b["type"].as_str()? {
            "text" => make(Said, b["text"].as_str()?),
            "thinking" => make(Thinking, b["thinking"].as_str()?),
            _ => None,
        });
    }
    if matches!(ty, "error" | "stream_error" | "turn.failed" | "task_failed")
        || event["is_error"] == true
    {
        return make(
            Error,
            event["message"]
                .as_str()
                .or_else(|| event["error"]["message"].as_str())
                .or_else(|| event["result"].as_str())
                .unwrap_or("Stream error")
                .trim(),
        )
        .or_else(|| make(Error, "Stream error"));
    }
    let item = event
        .get("item")
        .or_else(|| event.get("part"))
        .or_else(|| event.pointer("/properties/part"))
        .unwrap_or(event);
    let kind = item["type"].as_str()?;
    if matches!(kind, "todo_list" | "plan_update") {
        let steps = item.get("items").or_else(|| item.get("plan"))?.as_array()?;
        let step = steps
            .iter()
            .find(|s| matches!(s["status"].as_str(), Some("in_progress" | "inProgress")))
            .or_else(|| {
                steps
                    .iter()
                    .find(|s| s["completed"] != true && s["status"] != "completed")
            })?;
        return make(
            Step,
            step["text"].as_str().or_else(|| step["step"].as_str())?,
        );
    }
    if matches!(ty, "item.started" | "item.updated") {
        return None;
    }
    match kind {
        "agent_reasoning" | "reasoning" | "thinking" => make(Thinking, item["text"].as_str()?),
        "agent_message" | "text" => make(Said, item["text"].as_str()?),
        "result" => make(Said, item["result"].as_str()?),
        "task_complete" => make(Said, item["last_agent_message"].as_str()?),
        _ => None,
    }
}
