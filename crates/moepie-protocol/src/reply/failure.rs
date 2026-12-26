//! Failure is a terminal event of its own. The caller supplies only fields
//! that have already passed the gateway's credential and length checks.
use super::kind::FAILED;
use serde_json::{Value, json};

pub fn chat_failure(out: &mut Vec<u8>, detail: &Value, done: bool) {
    out.extend_from_slice(b"data: ");
    serde_json::to_writer(&mut *out, &json!({"error": detail})).expect("JSON value");
    out.extend_from_slice(b"\n\n");
    if done {
        out.extend_from_slice(b"data: [DONE]\n\n");
    }
}

pub(super) fn response_failure(
    out: &mut Vec<u8>,
    detail: &Value,
    meta: super::ReplyMeta<'_>,
    next: u64,
    output: Vec<Value>,
) {
    let super::ReplyMeta { model, id, created } = meta;
    let code = detail["code"].as_str().unwrap_or("server_error");
    let event = json!({"type": FAILED, "sequence_number": next, "response": {
        "id": id, "object": "response", "created_at": created, "model": model,
        "status": "failed", "output": output, "parallel_tool_calls": true, "tool_choice": "auto",
        "tools": [], "error": {"code": code, "message": detail["message"]}
    }});
    out.extend_from_slice(b"event: ");
    out.extend_from_slice(FAILED.as_bytes());
    out.extend_from_slice(b"\ndata: ");
    serde_json::to_writer(&mut *out, &event).expect("JSON value");
    out.extend_from_slice(b"\n\n");
}
