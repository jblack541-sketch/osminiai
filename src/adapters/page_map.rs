use crate::error::{OsMiniError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// One-shot CDP evaluation that stamps stable refs and returns a compact map.
pub const PAGE_MAP_JS: &str = r#"
(() => {
  const SEL = 'a,button,input,select,textarea,summary,[role],[onclick],[tabindex]:not([tabindex="-1"]),[contenteditable="true"]';
  const visible = (el) => {
    const st = window.getComputedStyle(el);
    if (!st || st.display === 'none' || st.visibility === 'hidden' || Number(st.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  const roleOf = (el) => {
    const explicit = (el.getAttribute('role') || '').trim();
    if (explicit) return explicit;
    const tag = el.tagName.toLowerCase();
    if (tag === 'a') return 'link';
    if (tag === 'button' || tag === 'summary') return 'button';
    if (tag === 'select') return 'combobox';
    if (tag === 'textarea') return 'textbox';
    if (tag === 'input') {
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'submit' || t === 'button' || t === 'reset' || t === 'image') return 'button';
      if (t === 'range') return 'slider';
      return 'textbox';
    }
    if (el.isContentEditable) return 'textbox';
    return tag;
  };
  const nameOf = (el) => {
    const aria = (el.getAttribute('aria-label') || '').trim();
    if (aria) return aria;
    const labelled = el.getAttribute('aria-labelledby');
    if (labelled) {
      const text = labelled.split(/\s+/).map((id) => {
        const n = document.getElementById(id);
        return n ? (n.innerText || n.textContent || '') : '';
      }).join(' ').trim();
      if (text) return text;
    }
    if (el.id) {
      const lab = document.querySelector('label[for="' + CSS.escape(el.id) + '"]');
      if (lab) {
        const t = (lab.innerText || lab.textContent || '').trim();
        if (t) return t;
      }
    }
    const placeholder = (el.getAttribute('placeholder') || '').trim();
    if (placeholder) return placeholder;
    const title = (el.getAttribute('title') || '').trim();
    if (title) return title;
    const alt = (el.getAttribute('alt') || '').trim();
    if (alt) return alt;
    const value = (el.value || '').trim();
    if (value && (el.tagName === 'BUTTON' || (el.tagName === 'INPUT' && /submit|button|reset/i.test(el.type || '')))) return value;
    const text = (el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim();
    return text.slice(0, 80);
  };
  const cssPath = (el) => {
    if (el.id) return '#' + CSS.escape(el.id);
    const parts = [];
    let node = el;
    while (node && node.nodeType === 1 && parts.length < 5) {
      let part = node.tagName.toLowerCase();
      const parent = node.parentElement;
      if (parent) {
        const same = Array.from(parent.children).filter((c) => c.tagName === node.tagName);
        if (same.length > 1) part += ':nth-of-type(' + (same.indexOf(node) + 1) + ')';
      }
      parts.unshift(part);
      if (node.id) {
        parts[0] = '#' + CSS.escape(node.id);
        break;
      }
      node = parent;
    }
    return parts.join(' > ');
  };
  document.querySelectorAll('[data-osminiai-ref]').forEach((el) => el.removeAttribute('data-osminiai-ref'));
  const items = [];
  const seen = new Set();
  for (const el of document.querySelectorAll(SEL)) {
    if (seen.has(el) || !visible(el)) continue;
    seen.add(el);
    const ref = items.length + 1;
    el.setAttribute('data-osminiai-ref', String(ref));
    const r = el.getBoundingClientRect();
    items.push({
      ref,
      role: roleOf(el),
      name: nameOf(el),
      tag: el.tagName.toLowerCase(),
      selector: '[data-osminiai-ref="' + ref + '"]',
      css: cssPath(el),
      box: { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }
    });
    if (items.length >= 80) break;
  }
  window.__osminiaiPageMap = items;
  return items;
})()
"#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PageMapBox {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PageMapElement {
    #[serde(rename = "ref")]
    pub ref_id: u32,
    pub role: String,
    pub name: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub selector: String,
    #[serde(default)]
    pub css: String,
    #[serde(default)]
    pub box_: Option<PageMapBox>,
}

impl PageMapElement {
    pub fn compact_line(&self) -> String {
        let name = self.name.trim();
        if name.is_empty() {
            format!("[{}] {}", self.ref_id, self.role)
        } else {
            format!("[{}] {} \"{}\"", self.ref_id, self.role, name.replace('"', "'"))
        }
    }
}

pub fn parse_page_map_value(value: &Value) -> Result<Vec<PageMapElement>> {
    let items = if let Some(arr) = value.as_array() {
        arr.clone()
    } else if let Some(arr) = value.get("elements").and_then(|v| v.as_array()) {
        arr.clone()
    } else {
        return Err(OsMiniError::Invalid(
            "page map result was not a list of elements".into(),
        ));
    };
    let mut out = Vec::new();
    for item in items {
        let ref_id = item
            .get("ref")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| OsMiniError::Invalid("page map element missing ref".into()))?
            as u32;
        let role = item
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("element")
            .to_string();
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tag = item
            .get("tag")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let selector = item
            .get("selector")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let css = item
            .get("css")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let box_ = item.get("box").and_then(|b| {
            Some(PageMapBox {
                x: b.get("x")?.as_i64()?,
                y: b.get("y")?.as_i64()?,
                w: b.get("w")?.as_i64()?,
                h: b.get("h")?.as_i64()?,
            })
        });
        out.push(PageMapElement {
            ref_id,
            role,
            name,
            tag,
            selector: if selector.is_empty() {
                selector_for_ref(ref_id)
            } else {
                selector
            },
            css,
            box_,
        });
    }
    Ok(out)
}

pub fn format_compact(elements: &[PageMapElement]) -> String {
    elements
        .iter()
        .map(PageMapElement::compact_line)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn selector_for_ref(ref_id: u32) -> String {
    format!("[data-osminiai-ref=\"{ref_id}\"]")
}

pub fn click_ref_js(ref_id: u32) -> String {
    format!(
        "(() => {{ const el = document.querySelector({}); if (!el) throw new Error('ref {ref_id} not found; run page_map first'); el.click(); return true; }})()",
        serde_json::to_string(&selector_for_ref(ref_id)).unwrap_or_else(|_| "''".into())
    )
}

pub fn type_ref_js(ref_id: u32, text: &str) -> String {
    format!(
        "(() => {{ const el = document.querySelector({}); if (!el) throw new Error('ref {ref_id} not found; run page_map first'); el.focus(); el.value = {}; el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); return el.value; }})()",
        serde_json::to_string(&selector_for_ref(ref_id)).unwrap_or_else(|_| "''".into()),
        serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
    )
}

pub fn page_map_payload(elements: &[PageMapElement]) -> Value {
    json!({
        "count": elements.len(),
        "compact": format_compact(elements),
        "elements": elements,
    })
}

pub fn ref_from_step_fields(
    action: &str,
    ref_id: Option<u32>,
    click_ref: Option<u32>,
    type_ref: Option<&Value>,
) -> Option<u32> {
    if let Some(id) = click_ref.or(ref_id) {
        return Some(id);
    }
    if let Some(value) = type_ref {
        if let Some(id) = value.as_u64() {
            return Some(id as u32);
        }
        if let Some(id) = value.get("ref").and_then(|v| v.as_u64()) {
            return Some(id as u32);
        }
    }
    let _ = action;
    None
}

pub fn text_from_type_ref(type_ref: Option<&Value>, fallback: Option<&str>) -> Option<String> {
    if let Some(value) = type_ref {
        if let Some(text) = value.get("text").and_then(|v| v.as_str()) {
            return Some(text.to_string());
        }
    }
    fallback.map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_and_formats_compact_page_map() {
        let raw = json!([
            {"ref": 1, "role": "button", "name": "Sign in", "tag": "button", "selector": "[data-osminiai-ref=\"1\"]", "css": "#signin", "box": {"x": 10, "y": 20, "w": 80, "h": 24}},
            {"ref": 2, "role": "textbox", "name": "Search", "tag": "input"},
            {"ref": 3, "role": "link", "name": "Download"}
        ]);
        let elements = parse_page_map_value(&raw).unwrap();
        assert_eq!(elements.len(), 3);
        assert_eq!(
            format_compact(&elements),
            "[1] button \"Sign in\"\n[2] textbox \"Search\"\n[3] link \"Download\""
        );
        assert_eq!(selector_for_ref(2), "[data-osminiai-ref=\"2\"]");
        assert!(click_ref_js(1).contains("data-osminiai-ref"));
        assert!(type_ref_js(2, "hello").contains("hello"));
    }

    #[test]
    fn reads_click_ref_and_type_ref_schema() {
        assert_eq!(
            ref_from_step_fields("click", None, Some(1), None),
            Some(1)
        );
        assert_eq!(
            ref_from_step_fields("type_ref", None, None, Some(&json!({"ref": 2, "text": "hi"}))),
            Some(2)
        );
        assert_eq!(
            text_from_type_ref(Some(&json!({"ref": 2, "text": "hi"})), None).as_deref(),
            Some("hi")
        );
    }
}
