use super::{providers::Provider, resources::*, *};

pub(super) fn auth(req: reqwest::RequestBuilder, p: &Provider) -> reqwest::RequestBuilder {
    if p.key.is_empty() {
        req
    } else {
        req.bearer_auth(&p.key)
    }
}
pub(super) fn base(p: &Provider) -> &str {
    p.base_url.trim_end_matches('/').trim_end_matches("/v1")
}

pub(super) async fn show(p: &Provider) -> Value {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
    else {
        return Value::Null;
    };
    match auth(client.post(format!("{}/api/show", base(p))), p)
        .json(&json!({"model":p.model}))
        .send()
        .await
        .and_then(|r| r.error_for_status())
    {
        Ok(r) => r.json().await.unwrap_or_default(),
        Err(_) => Value::Null,
    }
}

pub(super) fn context(
    p: &Provider,
    info: &Value,
    weights: Option<u64>,
    free: Option<u64>,
    headroom: u64,
    loaded: &[LoadedModel],
    need: usize,
) -> Option<usize> {
    let fields = &info["model_info"];
    let arch = fields["general.architecture"].as_str().unwrap_or("qwen35");
    let get = |key: &str| fields[format!("{arch}.{key}")].as_u64().filter(|n| *n > 0);
    let kv = || {
        let layers = get("block_count")?.div_ceil(get("full_attention_interval").unwrap_or(1));
        let dim = || Some(get("embedding_length")? / get("attention.head_count")?);
        let key = get("attention.key_length").or_else(dim)?;
        let value = get("attention.value_length").unwrap_or(key);
        layers
            .checked_mul(get("attention.head_count_kv")?)?
            .checked_mul(key.checked_add(value)?)?
            .checked_mul(2)
    };
    let per_token = kv().filter(|n| *n > 0).unwrap_or(64 * 1024);
    let same = loaded.iter().find(|m| m.name == p.model && m.size > 0);
    let maximum = p
        .context_window
        .min(get("context_length").unwrap_or(u64::MAX) as usize);
    let mut cap = maximum;
    let mut growth = None;
    if let Some(free) = free {
        let mib = 1024 * 1024;
        // Runtime residency already includes weights and the current KV cache.
        if let Some(current) = same
            .filter(|m| m.resident())
            .and_then(|m| m.context_length)
            .filter(|n| *n > 0 && *n <= maximum)
        {
            if free < REUSE_MIN_MB {
                return None;
            }
            if current >= need {
                return Some(current);
            }
            let extra = free
                .saturating_sub(headroom.max(REUSE_MIN_MB))
                .saturating_mul(mib)
                / per_token;
            cap = maximum.min(current.saturating_add(extra as usize));
            // Allow intermediate sizes when the next standard tier would not fit.
            growth = need.checked_next_multiple_of(512).filter(|n| *n <= cap);
        } else {
            let budget = free
                .saturating_mul(mib)
                .saturating_add(same.map_or(0, |m| m.size_vram));
            let weight = weights
                .or_else(|| same.map(|m| m.size.div_ceil(mib)))
                .unwrap_or(4096);
            let available =
                budget.saturating_sub(weight.saturating_add(headroom).saturating_mul(mib));
            cap = cap.min((available / per_token) as usize);
        }
    }
    if let Some(n) = same
        .and_then(|m| m.context_length)
        .filter(|n| *n >= need && *n <= cap)
    {
        return Some(n);
    }
    [8192, 16384, 32768, 4096]
        .into_iter()
        .map(|n| n.min(maximum))
        .find(|n| *n >= need && *n <= cap)
        .or(growth)
}

pub(super) fn native(body: &Value, ctx: usize) -> Value {
    let mut out = body.clone();
    out["stream"] = json!(false);
    out["options"] = json!({"num_ctx":ctx,"num_predict":body["max_tokens"]});
    out.as_object_mut().unwrap().remove("max_tokens");
    let mut names = std::collections::HashMap::new();
    for msg in out["messages"].as_array_mut().unwrap() {
        if let Some(calls) = msg.get_mut("tool_calls").and_then(Value::as_array_mut) {
            for call in calls {
                if let Some(id) = call["id"].as_str() {
                    names.insert(id.to_owned(), call["function"]["name"].clone());
                }
                let args = &mut call["function"]["arguments"];
                if let Some(s) = args.as_str() {
                    if let Ok(obj) = serde_json::from_str(s) {
                        *args = obj
                    }
                }
            }
        }
        if msg["role"] == "tool" {
            if let Some(name) = msg["tool_call_id"]
                .as_str()
                .and_then(|id| names.get(id))
                .cloned()
                .or_else(|| msg.get("name").cloned())
            {
                msg["tool_name"] = name;
            }
        }
    }
    out
}
pub(super) fn normalize(mut v: Value) -> Value {
    if v.get("message").is_none() || v.get("error").is_some() {
        return v;
    }
    let mut msg = v["message"].take();
    if let Some(calls) = msg.get_mut("tool_calls").and_then(Value::as_array_mut) {
        for (i, call) in calls.iter_mut().enumerate() {
            call["type"] = json!("function");
            if call["id"].is_null() {
                call["id"] = json!(format!("call_{i}"));
            }
            let args = &mut call["function"]["arguments"];
            if args.is_object() {
                *args = json!(args.to_string())
            }
        }
    }
    let mut out = json!({"choices":[{"message":msg}]});
    if v.get("prompt_eval_count").is_some() || v.get("eval_count").is_some() {
        let input = v["prompt_eval_count"].as_u64().unwrap_or_default();
        let output = v["eval_count"].as_u64().unwrap_or_default();
        out["usage"] = json!({"prompt_tokens":input,"completion_tokens":output,"total_tokens":input.saturating_add(output)});
    }
    out
}

// Include serialized schemas, chat template overhead and output separately.
pub(super) fn tokens(body: &Value) -> usize {
    (body["messages"].to_string().len() + body.get("tools").map_or(0, |v| v.to_string().len()))
        .div_ceil(3)
        + 128
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hybrid_cache_and_loaded_context() {
        let p = providers::defaults()
            .into_iter()
            .find(|p| p.id == "ollama")
            .unwrap();
        let info = json!({"model_info":{"general.architecture":"qwen35","qwen35.block_count":32,"qwen35.full_attention_interval":4,"qwen35.attention.head_count_kv":4,"qwen35.attention.key_length":256,"qwen35.attention.value_length":256,"qwen35.context_length":262144}});
        let loaded = |ctx| LoadedModel {
            name: p.model.clone(),
            size: 6926672849,
            size_vram: 5794556801,
            context_length: Some(ctx),
        };
        let choose =
            |free, ctx, need| context(&p, &info, Some(6248), Some(free), 512, &[loaded(ctx)], need);
        assert_eq!(choose(1500, 32768, 6500), Some(8192));
        assert_eq!(choose(1800, 16384, 6500), Some(16384));
        assert_eq!(choose(1500, 32768, 9000), None);
        assert_eq!(choose(770, 32768, 6500), None);
    }
    #[test]
    fn resident_context_budget() {
        let mut p = providers::defaults()
            .into_iter()
            .find(|p| p.id == "ollama")
            .unwrap();
        p.model = "local-coder:9b".into();
        p.context_window = 32768;
        let loaded = [LoadedModel {
            name: p.model.clone(),
            size: 5647431104,
            size_vram: 5647431104,
            context_length: Some(8192),
        }];
        let choose =
            |free, need| context(&p, &Value::Null, Some(6248), Some(free), 512, &loaded, need);
        assert_eq!(choose(965, 5866), Some(8192));
        assert_eq!(choose(127, 5866), None);
        assert_eq!(choose(965, 9000), Some(9216));
        assert_eq!(choose(965, 16384), None);
        assert_eq!(choose(1024, 16384), Some(16384));
        p.context_window = 4096;
        assert_eq!(
            context(&p, &Value::Null, Some(6248), Some(965), 512, &loaded, 4000),
            None
        );
    }
    #[test]
    fn native_tools_and_usage() {
        let response = normalize(
            json!({"message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"read","arguments":{"path":"a"}}}]},"prompt_eval_count":17,"eval_count":4}),
        );
        assert_eq!(response["usage"]["total_tokens"], 21);
        let msg = &response["choices"][0]["message"];
        assert!(msg["tool_calls"][0]["function"]["arguments"].is_string());
        let request = native(
            &json!({"messages":[msg,{"role":"tool","tool_call_id":"call_0","content":"abc"}],"max_tokens":100}),
            8192,
        );
        assert_eq!(
            request["messages"][0]["tool_calls"][0]["function"]["arguments"]["path"],
            "a"
        );
        assert_eq!(request["messages"][1]["tool_name"], "read");
        assert_eq!(request["messages"][1]["content"], "abc");
    }
}
