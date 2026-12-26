//! The gateway owns the ZCode sign-in. Send only the selected text and numbered
//! sources. Native account, conversation and message identifiers stay on the host.
use super::{
    prepare, request_error, response_body, validate_findings, Analysis, AnalysisFailure, Input,
    InputMessage, Source, CLIENT, INVALID_OUTPUT, MAGPIE_MODEL, MAX_MODEL_INFO_BYTES,
    MAX_RESPONSE_BYTES, MODEL_UNAVAILABLE, SYSTEM_PROMPT,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};

const MODELS: &str = "http://127.0.0.1:3425/v1/models";
const COMPLETIONS: &str = "http://127.0.0.1:3425/v1/chat/completions";
const FORMAT: &str = r#"Respond in Simplified Chinese with exactly one JSON object: {"findings":[{"index":0,"title":"...","detail":"...","suggestion":"...","important":false,"todo":true}]}. Use at most 6 distinct source indices, copied from messages. No markdown. Keep title under 60 characters and detail under 150. Write suggestion in first person as a short reply, or an empty string. Every thread is separate. A nonempty panelRule is a strict filter. If nothing qualifies, return {"findings":[]}."#;

pub(super) async fn available() -> bool {
    let Some(client) = CLIENT.as_ref() else {
        return false;
    };
    let Ok(response) = client
        .get(MODELS)
        .timeout(Duration::from_secs(3))
        .send()
        .await
    else {
        return false;
    };
    let Ok(bytes) = response_body(response, MAX_MODEL_INFO_BYTES).await else {
        return false;
    };
    #[derive(Deserialize)]
    struct Catalog {
        data: Vec<Model>,
    }
    #[derive(Deserialize)]
    struct Model {
        id: String,
    }
    serde_json::from_slice::<Catalog>(&bytes)
        .is_ok_and(|catalog| catalog.data.iter().any(|model| model.id == MAGPIE_MODEL))
}

fn request(input: &Input<'_>, max_tokens: i64) -> Value {
    let mut senders = BTreeMap::new();
    let rows: Vec<_> = input.messages.iter().map(|row| {
        let next = senders.len();
        let sender = *senders.entry((row.thread, row.sender)).or_insert(next);
        json!({"index":row.index,"thread":row.thread,"at":row.at,"sender":sender,"isSelf":row.is_self,"text":row.text})
    }).collect();
    let user = json!({"memory":input.memory,"panelRule":input.panel_rule,"messages":rows})
        .to_string()
        .replace('<', "\\u003c");
    json!({
        "model": MAGPIE_MODEL,
        "reasoning_effort": "low",
        "stream": false,
        "max_tokens": max_tokens,
        "response_format": {"type":"json_object"},
        "messages":[{"role":"system","content":format!("{SYSTEM_PROMPT}\n{FORMAT}")},{"role":"user","content":user}]
    })
}

#[derive(Deserialize)]
struct Completion {
    model: String,
    choices: Vec<Choice>,
    usage: Usage,
}
#[derive(Deserialize)]
struct Choice {
    finish_reason: String,
    message: Value,
}
#[derive(Deserialize)]
struct Usage {
    total_tokens: i64,
}

fn parse(bytes: &[u8], messages: &[InputMessage<'_>]) -> Result<Analysis, AnalysisFailure> {
    let reply: Completion = serde_json::from_slice(bytes).map_err(|_| INVALID_OUTPUT)?;
    let tokens = reply.usage.total_tokens;
    if tokens <= 0 {
        return Err(INVALID_OUTPUT.into());
    }
    let failure = |code| AnalysisFailure {
        code,
        tokens,
        messages: messages.len(),
    };
    if reply.model != MAGPIE_MODEL {
        return Err(failure("model_mismatch"));
    }
    let choice = reply
        .choices
        .first()
        .ok_or_else(|| failure(INVALID_OUTPUT))?;
    if choice.finish_reason != "stop" {
        return Err(failure(INVALID_OUTPUT));
    }
    let content = choice
        .message
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| failure(INVALID_OUTPUT))?;
    validate_findings(content, messages, tokens).map_err(failure)
}

pub(super) async fn analyze(
    messages: &[Source],
    memory: &str,
    rule: &str,
    remaining: i64,
) -> Result<Analysis, AnalysisFailure> {
    let (input, max_tokens) = prepare(
        messages,
        memory,
        rule,
        remaining - FORMAT.len().div_ceil(3) as i64,
    )?;
    let client = CLIENT.as_ref().ok_or(MODEL_UNAVAILABLE)?;
    let response = client
        .post(COMPLETIONS)
        .json(&request(&input, max_tokens))
        .send()
        .await
        .map_err(request_error)?;
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err("rate_limited".into());
    }
    parse(
        &response_body(response, MAX_RESPONSE_BYTES).await?,
        &input.messages,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_input_keeps_ids_and_display_names_private() {
        let sources = [Source {
            thread_id: "private-thread".into(),
            message_id: "private-msg".into(),
            server_id: "private-server".into(),
            sender: "private-sender".into(),
            chat: "private-room".into(),
            text: "need review".into(),
            is_self: false,
            at: 1,
        }];
        let (input, limit) = prepare(&sources, "", "", 5000).unwrap();
        let body = request(&input, limit);
        assert!(!body.to_string().contains("private-"));
        assert!(body.to_string().contains("need review"));
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(body["model"], "zcode/GLM-5.3-Flash");
    }

    #[test]
    fn completion_rejects_wrong_models_or_truncated_or_invented_sources_and_keeps_usage() {
        let mut response = json!({"model":MAGPIE_MODEL,"usage":{"total_tokens":591},"choices":[{"finish_reason":"stop","message":{"content":"{\"findings\":[]}"}}]});
        let read = |body: &Value| parse(&serde_json::to_vec(body).unwrap(), &[]);
        assert_eq!(read(&response).unwrap().tokens, 591);
        response["model"] = json!("other");
        assert_eq!(read(&response).unwrap_err().code, "model_mismatch");
        response["model"] = json!(MAGPIE_MODEL);
        response["choices"][0]["finish_reason"] = json!("length");
        assert_eq!(read(&response).unwrap_err().tokens, 591);
        response["choices"][0]["finish_reason"] = json!("stop");
        response["choices"][0]["message"]["content"] = json!(
            r#"{"findings":[{"index":4,"title":"A","detail":"B","suggestion":"","important":true,"todo":true}]}"#
        );
        assert_eq!(read(&response).unwrap_err().code, INVALID_OUTPUT);
    }
}
