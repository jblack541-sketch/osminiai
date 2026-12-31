//! Owner-only endpoints for the paired Mini phone: general files, approvals and agents.
//!
//! Every handler here calls `owner` first, so a request is refused with 403 unless it
//! carries the scoped phone token and does not look like it came from an agent. Agents hold
//! the bot token, never the phone token, and agent-launched processes carry the
//! `OSMINIAI_AGENT_COMMAND` marker or the agent headers. Decisions also need an explicit
//! `confirm` field of the form `<action>:<id>` that the phone sends only after the owner
//! taps OK in its confirmation dialog.
use super::*;
use axum::http::HeaderMap;
use serde::Deserialize;
use std::collections::HashSet;
use subtle::ConstantTimeEq;

pub(super) type Denied = (StatusCode, Json<Value>);
pub(super) type Out = std::result::Result<Json<Value>, Denied>;

pub(crate) const PHONE_CONTROL_DISABLED_MSG: &str =
    "Phone approvals and agent controls are not enabled on your computer. Enable them on your computer with `osminiai host phone-control allow` or in Host settings.";

pub(super) fn refuse(code: StatusCode, message: &str) -> Denied {
    (code, Json(json!({"ok": false, "error": message})))
}

/// Same markers `host_ui::exclude_agents` refuses on the local dashboard.
pub(crate) fn agent_request(headers: &HeaderMap) -> bool {
    headers.contains_key("x-osminiai-agent")
        || headers.get_all(header::USER_AGENT).iter().any(|v| {
            v.to_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .contains("osminiai-agent")
        })
}

/// Pure form of the owner check so every branch can be tested without touching the
/// process environment.
pub(crate) fn owner_check(
    phone_token: Option<String>,
    headers: &HeaderMap,
    agent_process: bool,
) -> std::result::Result<(), Denied> {
    if agent_process || agent_request(headers) {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "Agents cannot use owner endpoints",
        ));
    }
    let mut auth = headers.get_all(header::AUTHORIZATION).iter();
    let given = auth
        .next()
        .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "));
    let single = auth.next().is_none();
    let matches = given.zip(phone_token.as_deref()).is_some_and(|(given, token)| {
        !token.is_empty() && bool::from(given.ct_eq(token.as_bytes()))
    });
    if single && matches {
        Ok(())
    } else {
        Err(refuse(
            StatusCode::FORBIDDEN,
            "A paired phone is required",
        ))
    }
}

/// Owner check plus the explicit host-side grant required for approvals and agent control.
pub(crate) fn owner_control_check(
    phone_token: Option<String>,
    headers: &HeaderMap,
    agent_process: bool,
    phone_control_granted: bool,
) -> std::result::Result<(), Denied> {
    owner_check(phone_token, headers, agent_process)?;
    if phone_control_granted {
        Ok(())
    } else {
        Err(refuse(StatusCode::FORBIDDEN, PHONE_CONTROL_DISABLED_MSG))
    }
}

pub(super) fn owner(s: &DashboardState, headers: &HeaderMap) -> std::result::Result<(), Denied> {
    owner_check(
        s.companion.team().phone_token(),
        headers,
        std::env::var_os(crate::native::AGENT_MARKER).is_some(),
    )
}

pub(super) fn owner_control(s: &DashboardState, headers: &HeaderMap) -> std::result::Result<(), Denied> {
    owner_control_check(
        s.companion.team().phone_token(),
        headers,
        std::env::var_os(crate::native::AGENT_MARKER).is_some(),
        crate::host::phone_control_allowed(&s.kernel.config().home),
    )
}

pub(super) fn confirmed(given: &str, action: &str, id: &str) -> std::result::Result<(), Denied> {
    if given == format!("{action}:{id}") {
        Ok(())
    } else {
        Err(refuse(
            StatusCode::PRECONDITION_REQUIRED,
            "Explicit confirmation required: ask the owner, then send confirm as <action>:<id>",
        ))
    }
}

// ---- general files ----

const BLOCKED: &[&str] = &[
    "exe", "dll", "bat", "cmd", "com", "msi", "msp", "msu", "scr", "ps1", "psm1", "psd1", "vbs",
    "vbe", "wsf", "wsh", "hta", "pif", "cpl", "lnk", "reg", "jar", "apk", "app", "sh", "bash",
    "zsh", "fish", "ksh", "csh", "command", "so", "dylib", "pkg", "dmg", "deb", "rpm", "appimage",
    "msc", "jse", "js", "mjs", "cjs", "py", "pyw", "desktop", "iso", "cab", "ocx", "sys", "drv",
    "wasm",
];

fn executable_magic(b: &[u8]) -> bool {
    let pe = b.starts_with(b"MZ")
        && b.len() > 0x40
        && b[0x3c..0x40]
            .try_into()
            .ok()
            .map(|raw: [u8; 4]| u32::from_le_bytes(raw) as usize)
            .is_some_and(|off| b.get(off..off.saturating_add(4)) == Some(&b"PE\0\0"[..]));
    pe || b.starts_with(b"\x7fELF")
        || b.starts_with(b"#!")
        || b.starts_with(b"\x00asm")
        || b.starts_with(&[0xCA, 0xFE, 0xBA, 0xBE])
        || b.starts_with(&[0xFE, 0xED, 0xFA, 0xCE])
        || b.starts_with(&[0xFE, 0xED, 0xFA, 0xCF])
        || b.starts_with(&[0xCE, 0xFA, 0xED, 0xFE])
        || b.starts_with(&[0xCF, 0xFA, 0xED, 0xFE])
}

/// Checks a general file from the phone: it must have content, must not contain path
/// traversal or path separators, must not be a program or script, and its bytes must fit
/// what its extension claims.
pub(super) fn vet_upload(name: &str, bytes: &[u8]) -> std::result::Result<(), StatusCode> {
    if bytes.is_empty()
        || name.trim().is_empty()
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(BAD);
    }
    let clean = safe_name(name);
    let ext = clean
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if BLOCKED.contains(&ext.as_str()) || executable_magic(bytes) {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let fits = match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => image(bytes).is_some(),
        "pdf" => bytes.starts_with(b"%PDF-"),
        "zip" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" | "epub" => {
            bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")
        }
        "txt" | "md" | "csv" | "json" | "log" | "xml" | "yaml" | "yml" | "rtf" | "html" => {
            !bytes[..bytes.len().min(8192)].contains(&0)
        }
        _ => true,
    };
    if fits {
        Ok(())
    } else {
        Err(StatusCode::UNSUPPORTED_MEDIA_TYPE)
    }
}

/// Type the phone should use when it opens or shares a file. Downloads are always served
/// as attachments with `nosniff`, so this is only a hint.
pub(crate) fn mime_for(name: &str, image: bool) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        _ if image => "image/*",
        _ => "application/octet-stream",
    }
}

fn file_row(f: &Attachment, bot: &str, at: u64, from: &str) -> Value {
    json!({"id": f.id, "name": f.name, "size": f.size, "image": f.image,
           "mime": mime_for(&f.name, f.image), "at": at, "from": from, "bot": bot})
}

/// GET /api/phone/files: every file in the team history, newest first.
pub(crate) async fn files(State(s): State<DashboardState>, headers: HeaderMap) -> Out {
    owner(&s, &headers)?;
    let team = s.companion.team();
    team.refresh();
    let guard = team.log.lock();
    let log = guard
        .as_ref()
        .ok_or_else(|| refuse(StatusCode::INTERNAL_SERVER_ERROR, "History unavailable"))?;
    let mut rows = vec![];
    for p in &log.posts {
        for f in &p.files {
            rows.push(file_row(f, &p.bot, p.at, "agent"));
        }
    }
    for m in log.messages.iter().filter(|m| m.run.is_none()) {
        for f in &m.files {
            rows.push(file_row(f, &m.bot, m.at, "phone"));
        }
    }
    rows.sort_by(|a, b| b["at"].as_u64().cmp(&a["at"].as_u64()));
    Ok(Json(json!({"ok": true, "files": rows, "max_bytes": MAX, "max_files": 4})))
}

fn upload_error(code: StatusCode) -> Denied {
    let message = match code {
        StatusCode::PAYLOAD_TOO_LARGE => "File is too large (8 MiB total per upload)",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            "This file type is not allowed, or its content does not match its name"
        }
        _ => "Invalid upload",
    };
    refuse(code, message)
}

/// POST /api/phone/files: send documents or archives to a bot from the phone.
pub(crate) async fn upload(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Json(mut input): Json<SendMessage>,
) -> Out {
    owner(&s, &headers)?;
    if input.files.is_empty() || input.run.is_some() {
        return Err(upload_error(BAD));
    }
    if input.text.trim().is_empty() {
        input.text = format!("Sent {} file(s) from phone", input.files.len());
    }
    send_inner(s, input, true).await.map_err(upload_error)
}

// ---- approvals ----

/// GET /api/phone/approvals: waiting approvals, including paid ones with their cost.
pub(crate) async fn approvals(State(s): State<DashboardState>, headers: HeaderMap) -> Out {
    owner_control(&s, &headers)?;
    let gate = s.kernel.approvals();
    let mut items: Vec<Value> = gate
        .pending()
        .iter()
        .map(|a| {
            let mut v = json!(a);
            v["source"] = json!("gate");
            v["paid"] = json!(false);
            v
        })
        .collect();
    items.extend(crate::modal_jobs::phone_pending(&s.kernel.config().home));
    Ok(Json(json!({"ok": true, "enabled": gate.config().enabled, "approvals": items})))
}

#[derive(Deserialize)]
pub(crate) struct Decision {
    #[serde(default)]
    decision: String,
    #[serde(default)]
    confirm: String,
}

/// POST /api/phone/approvals/{id}/decide with `decision` approve|deny and `confirm`.
/// Paid cloud jobs keep the monthly spend guard: an over-limit job is refused (409) and
/// the job runner checks real billing again before anything starts.
pub(crate) async fn decide(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Decision>,
) -> Out {
    owner_control(&s, &headers)?;
    let approve = match body.decision.as_str() {
        "approve" => true,
        "deny" => false,
        _ => {
            return Err(refuse(
                StatusCode::BAD_REQUEST,
                "decision must be approve or deny",
            ))
        }
    };
    confirmed(&body.confirm, &body.decision, &id)?;
    let gate = s.kernel.approvals();
    if gate.pending().iter().any(|a| a.id == id) {
        let choice = if approve {
            crate::approvals::ApprovalDecision::Allow
        } else {
            crate::approvals::ApprovalDecision::Deny
        };
        return gate
            .decide(&id, choice)
            .map(|item| Json(json!({"ok": true, "state": item.state, "item": item})))
            .map_err(|_| refuse(StatusCode::NOT_FOUND, "Approval not found"));
    }
    if crate::modal_jobs::phone_has_pending(&id) {
        let home = s.kernel.config().home.clone();
        return tokio::task::spawn_blocking(move || {
            crate::modal_jobs::phone_decide(&home, &id, approve)
        })
        .await
        .map_err(|_| refuse(StatusCode::INTERNAL_SERVER_ERROR, "Decision failed"))?
        .map(Json)
        .map_err(|(code, message)| refuse(code, &message));
    }
    Err(refuse(StatusCode::NOT_FOUND, "Approval not found"))
}

// ---- agents ----

/// GET /api/phone/agents: launchable agents, runs and recently active agents.
pub(crate) async fn agents(State(s): State<DashboardState>, headers: HeaderMap) -> Out {
    owner_control(&s, &headers)?;
    let launchers = match launch::coders(State(s.clone())).await {
        Ok(Json(v)) => v["agents"].clone(),
        Err(_) => json!([]),
    };
    let store = secrets::Store::load(&s.companion.team().home)
        .map_err(|_| refuse(StatusCode::INTERNAL_SERVER_ERROR, "Secrets unavailable"))?;
    let mut runs = json!(*s.companion.runs().lock());
    store.clean(&mut runs);
    let mut seen = HashSet::new();
    let history = s.companion.history();
    let reporters: Vec<Value> = history
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["agent"].as_str().is_some_and(|a| seen.insert(a.to_owned())))
        .map(|row| json!({"agent": row["agent"], "state": row["state"], "updated_at": row["updated_at"]}))
        .collect();
    Ok(Json(json!({"ok": true, "launchers": launchers, "runs": runs, "reporters": reporters})))
}

#[derive(Deserialize)]
pub(crate) struct StartAgent {
    agent: String,
    task: String,
    #[serde(default)]
    confirm: String,
}

/// POST /api/phone/agents/start. Only a named agent plus a task can be started; a raw
/// `command` is never forwarded.
pub(crate) async fn start_agent(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Json(body): Json<StartAgent>,
) -> Out {
    owner_control(&s, &headers)?;
    let agent = body.agent.trim();
    let task = body.task.trim();
    if agent.is_empty()
        || agent.len() > 80
        || agent.chars().any(char::is_control)
        || task.is_empty()
        || task.contains('\0')
        || task.chars().count() > 4000
    {
        return Err(refuse(StatusCode::BAD_REQUEST, "Invalid agent or task"));
    }
    confirmed(&body.confirm, "start", agent)?;
    launch::launch(State(s), Json(json!({"agent": agent, "task": task})))
        .await
        .map_err(|(code, message)| refuse(code, message))
}

#[derive(Deserialize)]
pub(crate) struct Confirm {
    #[serde(default)]
    confirm: String,
}

/// POST /api/phone/agents/{id}/stop with `confirm` = `stop:<id>`.
pub(crate) async fn stop_agent(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Confirm>,
) -> Out {
    owner_control(&s, &headers)?;
    confirmed(&body.confirm, "stop", &id)?;
    launch::stop(State(s), Path(id))
        .await
        .map_err(|(code, message)| refuse(code, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approvals::ApprovalDecision;
    use axum::http::HeaderValue;

    fn bearer(token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
        h
    }

    struct Paired {
        s: DashboardState,
        phone: String,
        bot: String,
        _dir: tempfile::TempDir,
    }

    impl Paired {
        fn allow_control(&self) {
            crate::host::admin(
                &self.s.kernel.config().home,
                crate::host::Action::PhoneControl {
                    state: crate::host::PhoneControl::Allow,
                },
            )
            .unwrap();
        }
        fn revoke_control(&self) {
            crate::host::admin(
                &self.s.kernel.config().home,
                crate::host::Action::PhoneControl {
                    state: crate::host::PhoneControl::Revoke,
                },
            )
            .unwrap();
        }
    }

    async fn paired() -> Paired {
        let dir = tempfile::tempdir().unwrap();
        let s = super::super::tests::state(dir.path()).await;
        for action in ["rotate", "rotate_phone"] {
            let _ = settings(State(s.clone()), Json(json!({ "action": action })))
                .await
                .unwrap();
        }
        let team = s.companion.team();
        Paired {
            phone: team.phone_token().unwrap(),
            bot: team.token().unwrap(),
            s,
            _dir: dir,
        }
    }

    fn code(r: Out) -> u16 {
        match r {
            Ok(_) => 200,
            Err((c, _)) => c.as_u16(),
        }
    }

    #[test]
    fn owner_check_accepts_only_the_phone_token_and_never_agents() {
        let token = Some("phone-secret".to_string());
        assert!(owner_check(token.clone(), &bearer("phone-secret"), false).is_ok());
        for headers in [bearer("wrong"), bearer(""), HeaderMap::new()] {
            let (c, _) = owner_check(token.clone(), &headers, false).unwrap_err();
            assert_eq!(c, StatusCode::FORBIDDEN);
        }
        // No phone paired yet: nothing matches, even an empty bearer.
        assert!(owner_check(None, &bearer(""), false).is_err());
        // The right token is still refused when the caller looks like an agent.
        let mut agent = bearer("phone-secret");
        agent.insert("x-osminiai-agent", HeaderValue::from_static("1"));
        assert_eq!(owner_check(token.clone(), &agent, false).unwrap_err().0, StatusCode::FORBIDDEN);
        let mut ua = bearer("phone-secret");
        ua.insert(header::USER_AGENT, HeaderValue::from_static("OSminiAI-Agent/1"));
        assert_eq!(owner_check(token.clone(), &ua, false).unwrap_err().0, StatusCode::FORBIDDEN);
        let mut ua_lower = bearer("phone-secret");
        ua_lower.insert(header::USER_AGENT, HeaderValue::from_static("custom osminiai-agent/2"));
        assert_eq!(owner_check(token.clone(), &ua_lower, false).unwrap_err().0, StatusCode::FORBIDDEN);
        // A server running inside an agent process (OSMINIAI_AGENT_COMMAND) refuses too.
        assert_eq!(
            owner_check(token.clone(), &bearer("phone-secret"), true).unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        // Two Authorization headers are ambiguous.
        let mut two = bearer("phone-secret");
        two.append(header::AUTHORIZATION, HeaderValue::from_static("Bearer phone-secret"));
        assert!(owner_check(token.clone(), &two, false).is_err());
        // Approvals/agents require the explicit host-side phone_control grant.
        let (c, Json(body)) =
            owner_control_check(token.clone(), &bearer("phone-secret"), false, false).unwrap_err();
        assert_eq!(c, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], PHONE_CONTROL_DISABLED_MSG);
        assert!(owner_control_check(token, &bearer("phone-secret"), false, true).is_ok());
    }

    #[test]
    fn confirmation_must_name_the_action_and_id() {
        assert!(confirmed("approve:a1", "approve", "a1").is_ok());
        for bad in ["", "approve", "deny:a1", "approve:a2", "approve:a1 "] {
            assert_eq!(
                confirmed(bad, "approve", "a1").unwrap_err().0,
                StatusCode::PRECONDITION_REQUIRED
            );
        }
    }

    #[test]
    fn uploads_are_vetted_by_name_and_content() {
        assert!(vet_upload("report.pdf", b"%PDF-1.7 body").is_ok());
        assert!(vet_upload("notes.txt", b"hello").is_ok());
        assert!(vet_upload("a.zip", b"PK\x03\x04rest").is_ok());
        assert!(vet_upload("pic.png", b"\x89PNG\r\n\x1a\nrest").is_ok());
        assert!(vet_upload("data.bin", &[1, 2, 3, 0]).is_ok());
        assert_eq!(vet_upload("empty.txt", b"").unwrap_err(), BAD);
        assert_eq!(vet_upload("../../etc/passwd.txt", b"hello").unwrap_err(), BAD);
        assert_eq!(vet_upload("sub/notes.txt", b"hello").unwrap_err(), BAD);
        assert_eq!(vet_upload("sub\\notes.txt", b"hello").unwrap_err(), BAD);
        assert_eq!(vet_upload("bad\0.txt", b"hello").unwrap_err(), BAD);
        let unsupported = StatusCode::UNSUPPORTED_MEDIA_TYPE;
        assert_eq!(vet_upload("setup.exe", b"anything").unwrap_err(), unsupported);
        assert_eq!(vet_upload("run.SH", b"echo").unwrap_err(), unsupported);
        assert_eq!(vet_upload("script.py", b"print(1)").unwrap_err(), unsupported);
        assert_eq!(vet_upload("payload.js", b"alert(1)").unwrap_err(), unsupported);
        assert_eq!(vet_upload("run.zsh", b"echo hi").unwrap_err(), unsupported);
        assert_eq!(vet_upload("fake.pdf", b"not a pdf").unwrap_err(), unsupported);
        assert_eq!(vet_upload("fake.zip", b"nope").unwrap_err(), unsupported);
        assert_eq!(vet_upload("fake.png", b"nope").unwrap_err(), unsupported);
        assert_eq!(vet_upload("bin.txt", b"text\0binary").unwrap_err(), unsupported);
        assert_eq!(vet_upload("tool", b"\x7fELF....").unwrap_err(), unsupported);
        assert_eq!(vet_upload("notes.txt", b"#!/bin/sh\necho hi").unwrap_err(), unsupported);
        assert_eq!(vet_upload("mod.dat", b"\x00asm\x01\0\0\0").unwrap_err(), unsupported);
        let mut pe = vec![0u8; 0x80];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3c] = 0x40;
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        assert_eq!(vet_upload("notes.txt", &pe).unwrap_err(), unsupported);
        // Plain text that merely starts with MZ is fine.
        assert!(vet_upload("mz.txt", b"MZ is a code").is_ok());
        // A path in the name never reaches storage: only the file name is used.
        assert_eq!(safe_name("../../etc/passwd.txt"), "passwd.txt");
        assert_eq!(mime_for("a.PDF", false), "application/pdf");
        assert_eq!(mime_for("a.unknown", false), "application/octet-stream");
    }

    #[tokio::test]
    async fn existing_paired_phone_cannot_use_approvals_or_agents_until_host_grants() {
        let p = paired().await;
        let s = &p.s;
        // General files work for a paired phone, but approvals & agents are refused (403)
        // until the owner explicitly grants phone-control on the computer.
        assert_eq!(code(files(State(s.clone()), bearer(&p.phone)).await), 200);
        for res in [
            approvals(State(s.clone()), bearer(&p.phone)).await,
            decide(
                State(s.clone()),
                bearer(&p.phone),
                Path("x".into()),
                Json(Decision { decision: "approve".into(), confirm: "approve:x".into() }),
            )
            .await,
            agents(State(s.clone()), bearer(&p.phone)).await,
            start_agent(
                State(s.clone()),
                bearer(&p.phone),
                Json(StartAgent { agent: "codex".into(), task: "do it".into(), confirm: "start:codex".into() }),
            )
            .await,
            stop_agent(
                State(s.clone()),
                bearer(&p.phone),
                Path("x".into()),
                Json(Confirm { confirm: "stop:x".into() }),
            )
            .await,
        ] {
            let (status, Json(body)) = res.unwrap_err();
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(body["error"], PHONE_CONTROL_DISABLED_MSG);
        }
        // Grant on the host computer: approvals and agents now succeed.
        p.allow_control();
        assert_eq!(code(approvals(State(s.clone()), bearer(&p.phone)).await), 200);
        assert_eq!(code(agents(State(s.clone()), bearer(&p.phone)).await), 200);
        // Revoke on the host computer: immediately refused again.
        p.revoke_control();
        assert_eq!(code(approvals(State(s.clone()), bearer(&p.phone)).await), 403);
        assert_eq!(code(agents(State(s.clone()), bearer(&p.phone)).await), 403);
    }

    #[tokio::test]
    async fn every_endpoint_refuses_agents_and_unpaired_callers() {
        let p = paired().await;
        p.allow_control();
        let s = &p.s;
        let agent_headers = {
            let mut h = bearer(&p.phone);
            h.insert("x-osminiai-agent", HeaderValue::from_static("1"));
            h
        };
        for headers in [HeaderMap::new(), bearer("nope"), bearer(&p.bot), agent_headers] {
            assert_eq!(code(files(State(s.clone()), headers.clone()).await), 403);
            assert_eq!(code(approvals(State(s.clone()), headers.clone()).await), 403);
            assert_eq!(code(agents(State(s.clone()), headers.clone()).await), 403);
            let decision = Decision {
                decision: "approve".into(),
                confirm: "approve:x".into(),
            };
            assert_eq!(
                code(decide(State(s.clone()), headers.clone(), Path("x".into()), Json(decision)).await),
                403
            );
            let start = StartAgent {
                agent: "codex".into(),
                task: "do it".into(),
                confirm: "start:codex".into(),
            };
            assert_eq!(code(start_agent(State(s.clone()), headers.clone(), Json(start)).await), 403);
            let stop = Confirm { confirm: "stop:x".into() };
            assert_eq!(
                code(stop_agent(State(s.clone()), headers.clone(), Path("x".into()), Json(stop)).await),
                403
            );
            let upload_body: SendMessage = serde_json::from_value(
                json!({"bot":"b","text":"t","files":[{"name":"a.txt","data":"aGk="}]}),
            )
            .unwrap();
            assert_eq!(code(upload(State(s.clone()), headers, Json(upload_body)).await), 403);
        }
    }

    #[tokio::test]
    async fn gate_approval_needs_explicit_confirmation_then_allows_or_denies() {
        let p = paired().await;
        p.allow_control();
        let gate = p.s.kernel.approvals();
        gate.set_enabled(true).unwrap();
        gate.set_timeout_ms(20_000).unwrap();
        for (decision, allowed) in [("approve", true), ("deny", false)] {
            let waiter = gate.clone();
            let handle = std::thread::spawn(move || {
                waiter.require("delete", "Delete 3 files", Some("default"), json!({"count": 3}))
            });
            let id = loop {
                if let Some(a) = gate.pending().first() {
                    break a.id.clone();
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            };
            let listed = approvals(State(p.s.clone()), bearer(&p.phone)).await.unwrap().0;
            assert_eq!(listed["approvals"][0]["id"], id.as_str());
            assert_eq!(listed["approvals"][0]["paid"], false);
            let body = |confirm: &str| Decision {
                decision: decision.into(),
                confirm: confirm.into(),
            };
            let call = |confirm: String| {
                decide(State(p.s.clone()), bearer(&p.phone), Path(id.clone()), Json(body(&confirm)))
            };
            // Missing or wrong confirmation changes nothing.
            assert_eq!(code(call(String::new()).await), 428);
            assert_eq!(code(call(format!("{decision}:other")).await), 428);
            assert_eq!(gate.pending().len(), 1);
            assert_eq!(code(call(format!("{decision}:{id}")).await), 200);
            let result = handle.join().unwrap();
            if allowed {
                assert_eq!(result.unwrap(), ApprovalDecision::Allow);
            } else {
                assert!(result.is_err());
            }
            assert!(gate.pending().is_empty());
        }
        let bad = Decision { decision: "undo".into(), confirm: "undo:x".into() };
        assert_eq!(code(decide(State(p.s.clone()), bearer(&p.phone), Path("x".into()), Json(bad)).await), 400);
        let unknown = Decision { decision: "approve".into(), confirm: "approve:nope".into() };
        assert_eq!(code(decide(State(p.s.clone()), bearer(&p.phone), Path("nope".into()), Json(unknown)).await), 404);
    }

    #[tokio::test]
    async fn paid_approval_keeps_the_spend_guard() {
        let p = paired().await;
        p.allow_control();
        let home = p.s.kernel.config().home.clone();
        crate::modal_jobs::test_set_limit(&home, 0.5);
        crate::modal_jobs::test_add_pending("paid-phone-over", 3.0);
        crate::modal_jobs::test_add_pending("paid-phone-deny", 3.0);
        let listed = approvals(State(p.s.clone()), bearer(&p.phone)).await.unwrap().0;
        let row = listed["approvals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "paid-phone-over")
            .unwrap();
        assert_eq!(row["paid"], true);
        assert_eq!(row["source"], "modal");
        assert_eq!(row["over_limit"], true);
        assert_eq!(row["estimated_cost_usd"], 3.0);
        let call = |id: &str, decision: &str, confirm: &str| {
            decide(
                State(p.s.clone()),
                bearer(&p.phone),
                Path(id.to_string()),
                Json(Decision { decision: decision.into(), confirm: confirm.into() }),
            )
        };
        // No confirmation: nothing is consumed and nothing starts.
        assert_eq!(code(call("paid-phone-over", "approve", "").await), 428);
        assert!(crate::modal_jobs::phone_has_pending("paid-phone-over"));
        // Confirmed, but the estimate passes the monthly limit: refused, never started.
        assert_eq!(code(call("paid-phone-over", "approve", "approve:paid-phone-over").await), 409);
        assert!(!crate::modal_jobs::phone_has_pending("paid-phone-over"));
        // Denying a paid job is allowed and simply discards it.
        assert_eq!(code(call("paid-phone-deny", "deny", "deny:paid-phone-deny").await), 200);
        assert!(!crate::modal_jobs::phone_has_pending("paid-phone-deny"));
    }

    #[tokio::test]
    async fn agents_list_start_and_stop_need_confirmation() {
        let p = paired().await;
        p.allow_control();
        launch::record_test_run(&p.s.companion, "run-phone-1", "log");
        let listed = agents(State(p.s.clone()), bearer(&p.phone)).await.unwrap().0;
        assert!(listed["runs"].as_array().unwrap().iter().any(|r| r["id"] == "run-phone-1"));
        assert!(listed["launchers"].is_array());
        let start = |confirm: &str, agent: &str| {
            start_agent(
                State(p.s.clone()),
                bearer(&p.phone),
                Json(StartAgent { agent: agent.into(), task: "write tests".into(), confirm: confirm.into() }),
            )
        };
        assert_eq!(code(start("", "no-such-agent").await), 428);
        assert_eq!(code(start("start:other", "no-such-agent").await), 428);
        // Confirmed, but there is no such agent, so nothing runs.
        assert_eq!(code(start("start:no-such-agent", "no-such-agent").await), 400);
        let empty = StartAgent { agent: " ".into(), task: "x".into(), confirm: String::new() };
        assert_eq!(code(start_agent(State(p.s.clone()), bearer(&p.phone), Json(empty)).await), 400);
        let stop = |confirm: &str| {
            stop_agent(
                State(p.s.clone()),
                bearer(&p.phone),
                Path("run-phone-1".into()),
                Json(Confirm { confirm: confirm.into() }),
            )
        };
        assert_eq!(code(stop("").await), 428);
        assert_eq!(code(stop("stop:run-phone-2").await), 428);
        assert_eq!(code(stop("stop:run-phone-1").await), 200);
        let missing = stop_agent(
            State(p.s.clone()),
            bearer(&p.phone),
            Path("ghost".into()),
            Json(Confirm { confirm: "stop:ghost".into() }),
        )
        .await;
        assert_eq!(code(missing), 404);
    }

    #[tokio::test]
    async fn general_files_upload_list_and_download() {
        let p = paired().await;
        let send = |name: &str, bytes: &[u8]| {
            let body: SendMessage = serde_json::from_value(json!({
                "bot": "filebot", "text": "", "files": [{"name": name, "data": STANDARD.encode(bytes)}]
            }))
            .unwrap();
            upload(State(p.s.clone()), bearer(&p.phone), Json(body))
        };
        let pdf = b"%PDF-1.4\n1 0 obj\n%%EOF".to_vec();
        // Path traversal and path separators in uploaded names are rejected.
        assert_eq!(code(send("../../quarterly report.pdf", &pdf).await), 400);
        assert_eq!(code(send("sub/notes.txt", b"plain notes").await), 400);
        assert_eq!(code(send("quarterly report.pdf", &pdf).await), 200);
        assert_eq!(code(send("bundle.zip", b"PK\x03\x04zipdata").await), 200);
        assert_eq!(code(send("notes.txt", b"plain notes").await), 200);
        // Programs, scripts, mismatched content, empty files and oversize files are refused.
        assert_eq!(code(send("setup.exe", b"MZ").await), 415);
        assert_eq!(code(send("evil.txt", b"#!/bin/sh\nrm -rf /").await), 415);
        assert_eq!(code(send("fake.pdf", b"just text").await), 415);
        assert_eq!(code(send("empty.txt", b"").await), 400);
        assert_eq!(code(send("big.bin", &vec![7u8; 8 * 1024 * 1024 + 1]).await), 413);
        let listed = files(State(p.s.clone()), bearer(&p.phone)).await.unwrap().0;
        let rows = listed["files"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "{rows:?}");
        let report = rows.iter().find(|r| r["name"] == "quarterly report.pdf").unwrap();
        assert_eq!(report["mime"], "application/pdf");
        assert_eq!(report["image"], false);
        assert_eq!(report["from"], "phone");
        assert_eq!(report["size"], pdf.len());
        let id = report["id"].as_str().unwrap().to_string();
        let res = file(State(p.s.clone()), Path(id)).await.unwrap();
        assert_eq!(res.headers()[header::CONTENT_TYPE], "application/octet-stream");
        assert_eq!(res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert!(res.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("attachment;"));
        let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
        assert_eq!(&body[..], &pdf[..]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_download_rejects_path_traversal_and_escaping_symlinks() {
        let p = paired().await;
        let body: SendMessage = serde_json::from_value(json!({
            "bot": "filebot", "text": "", "files": [{"name": "ok.txt", "data": STANDARD.encode(b"safe")}]
        }))
        .unwrap();
        assert_eq!(code(upload(State(p.s.clone()), bearer(&p.phone), Json(body)).await), 200);
        let listed = files(State(p.s.clone()), bearer(&p.phone)).await.unwrap().0;
        let id = listed["files"][0]["id"].as_str().unwrap().to_string();
        // Path traversal IDs are refused.
        assert_eq!(
            file(State(p.s.clone()), Path("../history.json".into())).await.unwrap_err(),
            StatusCode::NOT_FOUND
        );
        // A symlink planted in the team folder pointing outside is refused (never read).
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, b"TOP_SECRET").unwrap();
        let stored = p.s.companion.team().home().join("team").join(&id);
        std::fs::remove_file(&stored).unwrap();
        std::os::unix::fs::symlink(&secret, &stored).unwrap();
        assert_eq!(
            file(State(p.s.clone()), Path(id)).await.unwrap_err(),
            StatusCode::FORBIDDEN
        );
    }
}
