use super::*;
use crate::transfer;
use base64::engine::general_purpose::STANDARD;

fn invalid(s: &str) -> OsMiniError {
    OsMiniError::Invalid(s.into())
}

pub(super) fn validate(step: &BrowserStep) -> Result<()> {
    match step.action.as_str() {
        "press" | "key_press" | "key" => {
            key(step)?;
        }
        "hover" => {
            resolve_step_selector(step)?;
        }
        "upload" => {
            resolve_step_selector(step)?;
            transfer::validate(
                step.path
                    .as_deref()
                    .ok_or_else(|| invalid("upload needs path"))?,
            )?;
        }
        "download" => {
            let url = reqwest::Url::parse(step.url.as_deref().unwrap_or_default())
                .map_err(|_| invalid("download needs URL"))?;
            if !matches!(url.scheme(), "http" | "https") {
                return Err(invalid("download requires HTTP(S)"));
            }
            transfer::validate(
                step.output
                    .as_deref()
                    .ok_or_else(|| invalid("download needs output"))?,
            )?;
        }
        _ => {}
    }
    Ok(())
}

fn key(step: &BrowserStep) -> Result<Value> {
    let mut mask = 0;
    for m in &step.modifiers {
        mask |= match m.to_ascii_lowercase().as_str() {
            "alt" => 1,
            "ctrl" | "control" => 2,
            "meta" | "cmd" => 4,
            "shift" => 8,
            _ => return Err(invalid("unknown key modifier")),
        };
    }
    let k = step.key.as_deref().unwrap_or_default();
    let (k, vk) = match k {
        "Enter" => (k, 13),
        "Tab" => (k, 9),
        "Escape" => (k, 27),
        "Backspace" => (k, 8),
        "Delete" => (k, 46),
        "ArrowLeft" => (k, 37),
        "ArrowUp" => (k, 38),
        "ArrowRight" => (k, 39),
        "ArrowDown" => (k, 40),
        "PageUp" => (k, 33),
        "PageDown" => (k, 34),
        "Home" => (k, 36),
        "End" => (k, 35),
        "Space" => (" ", 32),
        _ if k.chars().count() == 1 => (
            k,
            if k.is_ascii() {
                k.as_bytes()[0].to_ascii_uppercase()
            } else {
                0
            },
        ),
        _ => return Err(invalid("expected a single character or navigation key")),
    };
    let mut event = json!({"type":"keyDown","key":k,"windowsVirtualKeyCode":vk,"modifiers":mask});
    if mask & 7 == 0 {
        if k == "Enter" {
            event["text"] = json!("\r")
        } else if k.chars().count() == 1 {
            event["text"] = json!(if mask & 8 != 0 {
                k.to_uppercase()
            } else {
                k.into()
            })
        }
    }
    Ok(event)
}

async fn press(c: &mut CdpClient, mut event: Value) -> Result<()> {
    c.call("Input.dispatchKeyEvent", event.clone()).await?;
    event["type"] = json!("keyUp");
    event.as_object_mut().unwrap().remove("text");
    c.call("Input.dispatchKeyEvent", event).await?;
    Ok(())
}

fn mouse(step: &BrowserStep, x: f64, y: f64) -> Vec<Value> {
    let mut events = vec![json!({"type":"mouseMoved","x":x,"y":y})];
    match step.action.as_str() {
        "scroll" => events.push(json!({
            "type":"mouseWheel", "x":x, "y":y,
            "deltaX":step.delta_x.unwrap_or(0.), "deltaY":step.delta_y.unwrap_or(400.)
        })),
        "hover" => {}
        _ => {
            for (ty, buttons) in [("mousePressed", 1), ("mouseReleased", 0)] {
                events.push(json!({
                    "type":ty, "button":"left", "buttons":buttons, "clickCount":1, "x":x, "y":y
                }))
            }
        }
    }
    events
}

fn pointer_error(code: &str, selector: &str) -> OsMiniError {
    let message = if code == "element_covered" {
        "element hidden or covered"
    } else {
        "selector not found"
    };
    OsMiniError::BrowserInput(
        json!({"ok":false,"error":{"code":code,"selector":selector,"message":message}}),
    )
}
#[test]
fn covered_json() {
    let e = pointer_error("element_covered", "[title=\"a\"]");
    let v: Value = serde_json::from_str(&e.to_string()).unwrap();
    assert_eq!(v["error"]["code"], "element_covered");
    assert_eq!(v["ok"], false);
}
pub(super) fn enabled_element(step: &BrowserStep, selector: &str) -> String {
    format!(
        "{}({},{})",
        include_str!("enabled.js"),
        json!(selector),
        json!(step.text)
    )
}

pub(super) async fn pointer(
    c: &mut CdpClient,
    step: &BrowserStep,
    selector: Option<&str>,
) -> Result<()> {
    let point = if let Some(s) = selector {
        c.evaluate(&format!(
            r#"(()=>{{
            const e={}; if(!e)return 'selector_not_found';
            e.scrollIntoView({{block:'center',inline:'nearest',behavior:'instant'}});
            for(const r of e.getClientRects()){{
                const l=Math.max(0,r.left), t=Math.max(0,r.top);
                const w=Math.min(innerWidth,r.right)-l, h=Math.min(innerHeight,r.bottom)-t;
                if(w<=0 || h<=0)continue;
                for(const [u,v] of [[.5,.5],[.2,.2],[.8,.8],[.2,.8],[.8,.2]]){{
                    const x=l+w*u,y=t+h*v;
                    if(e.contains(document.elementFromPoint(x,y)))return [x,y];
                }}
            }}
            return 'element_covered';
        }})()"#,
            if step.wait_enabled || step.text.is_some() {
                enabled_element(step, s)
            } else {
                format!("document.querySelector({})", json!(s))
            }
        ))
        .await?
    } else {
        c.evaluate("[innerWidth/2,innerHeight/2]").await?
    };
    if let Some(code) = point.as_str() {
        return Err(pointer_error(code, selector.unwrap_or_default()));
    }
    let coord = |i: usize| {
        point[i]
            .as_f64()
            .ok_or_else(|| invalid("no visible input point"))
    };
    for event in mouse(step, coord(0)?, coord(1)?) {
        c.call("Input.dispatchMouseEvent", event).await?;
    }
    Ok(())
}

pub(super) async fn replace(c: &mut CdpClient, selector: &str, text: &str) -> Result<Value> {
    let s = serde_json::to_string(selector)?;
    c.evaluate(&format!(r#"(()=>{{
        const e=document.querySelector({s});if(!e)throw Error('selector not found');
        e.scrollIntoView({{block:'nearest',behavior:'instant'}});e.focus();
        if(document.activeElement!==e || e.readOnly)throw Error('target not editable');
        if(e.select)e.select();else if(e.isContentEditable)window.getSelection().selectAllChildren(e);
        else throw Error('target not editable');
    }})()"#)).await?;
    if text.is_empty() {
        press(
            c,
            json!({"type":"keyDown","key":"Backspace","windowsVirtualKeyCode":8}),
        )
        .await?
    } else {
        c.call("Input.insertText", json!({"text":text})).await?;
    }
    c.evaluate(&format!(
        "document.querySelector({s})?.value ?? document.querySelector({s})?.textContent"
    ))
    .await
}

async fn read_stream(c: &mut CdpClient, handle: &str, max: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    loop {
        let chunk = c
            .call("IO.read", json!({"handle":handle,"size":65536}))
            .await?;
        let data = chunk["data"]
            .as_str()
            .ok_or_else(|| invalid("missing download chunk"))?;
        if chunk["base64Encoded"] == true {
            buf.extend(
                STANDARD
                    .decode(data)
                    .map_err(|_| invalid("invalid download chunk"))?,
            )
        } else {
            buf.extend_from_slice(data.as_bytes())
        }
        transfer::check(buf.len(), max)?;
        if chunk["eof"] == true {
            return Ok(buf);
        }
    }
}

pub(super) async fn run(
    c: &mut CdpClient,
    ctx: &InteractContext<'_>,
    step: &BrowserStep,
) -> Result<StepResult> {
    if step_ref(step).is_some() {
        ensure_page_map(c).await?;
    }
    match step.action.as_str() {
        "press" | "key_press" | "key" => press(c, key(step)?).await?,
        "hover" | "scroll" => {
            let selector = if step.selector.is_some() || step_ref(step).is_some() {
                Some(resolve_step_selector(step)?)
            } else {
                None
            };
            pointer(c, step, selector.as_deref()).await?;
        }
        "upload" => {
            let path = transfer::source(ctx.home, ctx.vfs, step.path.as_deref().unwrap())?;
            let root = c.call("DOM.getDocument", json!({"depth":0})).await?;
            let node = c
                .call(
                    "DOM.querySelector",
                    json!({
                        "nodeId":root["root"]["nodeId"],
                        "selector":resolve_step_selector(step)?
                    }),
                )
                .await?;
            c.call(
                "DOM.setFileInputFiles",
                json!({"nodeId":node["nodeId"],"files":[dunce::simplified(&path)]}),
            )
            .await?;
        }
        "download" => {
            let out = step.output.as_deref().unwrap();
            transfer::resolve(ctx.home, ctx.vfs, out, true)?;
            let tree = c.call("Page.getFrameTree", json!({})).await?;
            let res = c
                .call(
                    "Network.loadNetworkResource",
                    json!({
                        "frameId":tree["frameTree"]["frame"]["id"],
                        "url":step.url,
                        "options":{"disableCache":true,"includeCredentials":true}
                    }),
                )
                .await?;
            let r = &res["resource"];
            let handle = r["stream"]
                .as_str()
                .ok_or_else(|| invalid("download unavailable"))?;
            let bytes = if r["success"] == true
                && (200..300).contains(&r["httpStatusCode"].as_u64().unwrap_or(0))
            {
                read_stream(c, handle, ctx.max_output_bytes.min(transfer::MAX)).await
            } else {
                Err(invalid("download failed"))
            };
            let _ = c.call("IO.close", json!({"handle":handle})).await;
            let bytes = bytes?;
            transfer::resolve(ctx.home, ctx.vfs, out, true)?;
            ctx.vfs.write(out, &bytes)?;
            return Ok(ok_step(
                step,
                Some(json!({"bytes":bytes.len()})),
                Some(out.into()),
            ));
        }
        _ => unreachable!(),
    }
    Ok(ok_step(step, None, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn events() {
        let s = parse_steps(&json!({"steps":[
            {"action":"press","key":"Enter","modifiers":["Ctrl","Shift"]},
            {"action":"scroll","delta_y":-80},
            {"action":"hover","selector":"a"},
            {"action":"click_ref","ref":1}
        ]}))
        .unwrap();
        assert_eq!(key(&s[0]).unwrap()["modifiers"], 10);
        assert_eq!(mouse(&s[1], 1., 2.)[1]["deltaY"], -80.);
        assert_eq!(mouse(&s[2], 1., 2.).len(), 1);
        assert_eq!(mouse(&s[3], 1., 2.)[2]["type"], "mouseReleased");
        for step in [
            json!({"action":"download","url":"file:///x","output":"safe"}),
            json!({"action":"upload","selector":"input","path":"../x"}),
        ] {
            assert!(parse_steps(&json!({"steps":[step]})).is_err())
        }
    }
}
