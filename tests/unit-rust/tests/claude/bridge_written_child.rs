use super::{paste, print_text, transcript_path, write_result};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, Read, Write},
    path::PathBuf,
};

pub(super) enum Next {
    Done,
    Finished,
    SameMessage,
    NewMessage,
}

pub(super) fn pattern(prompt: &str) -> Option<&str> {
    prompt
        .split_once("CHECK-WRITTEN-")?
        .1
        .split_whitespace()
        .next()
}

pub(super) fn reply(
    pattern: &str,
    prompt: &str,
    session: Option<&str>,
    mut terminal: Option<&mut impl Read>,
    output: &mut impl Write,
    assistant: &impl Fn(&str, &str, Value, (u32, u32)) -> Value,
) -> Next {
    let root = PathBuf::from(env::var_os("FAKE_D2_ROOT").unwrap());
    fs::write(root.join(format!("probe-prompt-{pattern}")), prompt).unwrap();
    if pattern == "SIGNED" {
        signed(output, session, assistant);
        return Next::Done;
    }
    let (before, chunks): (&str, &[&str]) = match pattern {
        "MIDDLE" => ("An example is [tool call lookup] in plain text.", &[]),
        "HISTORY" => ("Read history.", &[]),
        "LITERALS" => (
            "一只猫\n[tooling] fixed\n[tool]\n  [tool calls] are made with tools\n",
            &[
                "use <in",
                "voke name=\"x\"> to call\n<invoked> later\n  [工具] 调用 …\n[tool callé]\n\n<function_call",
            ],
        ),
        "INVOKE" | "NOINPUT" | "CLOSED-INPUT" => (
            "Before.\n",
            &[
                "<in",
                "voke name=\"lookup\"><parameter name=\"item\">written</parameter></invoke>\n*Result: invented*",
            ],
        ),
        "WRAPPED" => (
            "Before.\n",
            &[
                "<fun",
                "ction_calls>",
                "\n<invoke name=\"lookup\"><parameter name=\"item\">written</parameter></invoke>\n</function_calls>\n*Result: invented*",
            ],
        ),
        "UTF8" => ("好的。🦀\n", &["\t[tool", " call lookup]", "\ninvented"]),
        "MULTI" | "REAL-MULTI" => (
            "Before.\n",
            &["Another line.\n", "[tool", " call lookup]\ninvented"],
        ),
        "EMPTY" => ("", &["[tool", " call lookup]\ninvented"]),
        _ => (
            "Before.\n",
            &[
                "[tool",
                " call lookup id=fabricated args={\"item\":\"written\"}]\n[tool result id=fabricated]\ninvented",
            ],
        ),
    };
    let mut chunks = std::iter::once(before)
        .chain(chunks.iter().copied())
        .peekable();
    while let Some(text) = chunks.next() {
        let mut row = assistant(
            "msg_written",
            "end_turn",
            json!([{"type":"text","text":text}]),
            (11, 5),
        );
        if chunks.peek().is_some() || matches!(pattern, "REAL" | "REAL-MULTI") {
            row["message"]["stop_reason"] = Value::Null;
        }
        if pattern == "CACHE" {
            cache_usage(&mut row, (2, 2, 1));
        }
        writeln!(output, "{row}").unwrap();
    }
    match pattern {
        "REAL" | "REAL-MULTI" => return Next::SameMessage,
        "MIDDLE" | "HISTORY" | "NOINPUT" | "CLOSED-INPUT" => return Next::Done,
        "LITERALS" => {
            write_result(output, session);
            wait_for_input(terminal, &root, pattern);
            return Next::Finished;
        }
        "FAILED" => {
            failed(output, session, assistant);
            return Next::Finished;
        }
        _ => {}
    }
    write_result(output, session);
    let new = if let Some(input) = terminal.as_mut() {
        show_prompt_for_turn();
        paste(input)
    } else {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line).unwrap();
        line
    };
    fs::write(root.join(format!("second-input-{pattern}")), &new).unwrap();
    if new.is_empty() {
        return Next::Finished;
    }
    if matches!(pattern, "UNWRITTEN" | "REPLACED") {
        let (_, path) = transcript_path(session.unwrap());
        fs::write(root.join("owned-transcript"), path.to_str().unwrap()).unwrap();
        wait_for_input(terminal, &root, pattern);
        return Next::Finished;
    }
    let text = if let Some(session) = session {
        if pattern == "STALE" {
            transcript_user(output, session, "a stale terminal row");
            writeln!(
                output,
                "{}",
                assistant(
                    "msg_stale",
                    "end_turn",
                    json!([{"type":"text","text":"stale answer"}]),
                    (90, 90)
                )
            )
            .unwrap();
            write_result(output, Some(session));
        }
        transcript_user(output, session, &new);
        new
    } else {
        let row: Value = serde_json::from_str(&new).unwrap();
        assert_eq!(row["type"], "user");
        assert_eq!(row["message"]["role"], "user");
        print_text(&new)
    };
    assert!(text.contains("instead of calling the tools"), "{text}");
    match pattern {
        "HALT" => {
            show_prompt_for_turn();
            wait_for_input(terminal, &root, pattern);
            Next::Finished
        }
        "FAILED-NEXT" => {
            failed(output, session, assistant);
            Next::Finished
        }
        "AGAIN" => {
            let row = assistant(
                "msg_again",
                "end_turn",
                json!([{"type":"text","text":"Still writing.\n<invoke name=\"lookup\"><parameter name=\"item\">written</parameter></invoke>"}]),
                (13, 6),
            );
            writeln!(output, "{row}").unwrap();
            write_result(output, session);
            wait_for_input(terminal, &root, pattern);
            Next::Finished
        }
        _ => Next::NewMessage,
    }
}

pub(super) fn cache_usage(row: &mut Value, (read, short, hour): (u32, u32, u32)) {
    let usage = &mut row["message"]["usage"];
    usage["cache_read_input_tokens"] = read.into();
    usage["cache_creation_input_tokens"] = (short + hour).into();
    usage["cache_creation"] =
        json!({"ephemeral_5m_input_tokens":short,"ephemeral_1h_input_tokens":hour});
}

fn signed(
    output: &mut impl Write,
    session: Option<&str>,
    assistant: &impl Fn(&str, &str, Value, (u32, u32)) -> Value,
) {
    let sealed = json!({"type":"redacted_thinking","data":"synthetic-sealed"});
    if session.is_some() {
        let row = assistant(
            "msg_signed",
            "end_turn",
            json!([
                {"type":"thinking","thinking":"synthetic thought","signature":"sig_synthetic"},
                sealed, {"type":"text","text":"synthetic answer"}
            ]),
            (11, 5),
        );
        writeln!(output, "{row}").unwrap();
        return;
    }
    for event in [
        json!({"type":"message_start","message":{"id":"msg_signed","model":"synthetic-model","role":"assistant","usage":{"input_tokens":11,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"synthetic thought"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig_"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"synthetic"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":sealed}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"synthetic answer"}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}),
        json!({"type":"message_stop"}),
    ] {
        writeln!(output, "{}", json!({"type":"stream_event","event":event})).unwrap();
    }
}

fn show_prompt_for_turn() {
    if std::env::var_os("FAKE_D2_PRINT").is_none() {
        super::show_prompt();
    }
}

fn transcript_user(output: &mut impl Write, session: &str, prompt: &str) {
    let (cwd, _) = transcript_path(session);
    writeln!(
        output,
        "{}",
        json!({"type":"user","cwd":cwd,"sessionId":session,"message":{"content":prompt}})
    )
    .unwrap();
}

fn wait_for_input(terminal: Option<&mut impl Read>, root: &std::path::Path, pattern: &str) {
    let mut byte = [0];
    let read = if let Some(input) = terminal {
        input.read(&mut byte)
    } else {
        io::stdin().lock().read(&mut byte)
    };
    if matches!(read, Ok(1)) {
        fs::write(root.join(format!("extra-input-{pattern}")), byte).unwrap();
    }
}

fn failed(
    output: &mut impl Write,
    session: Option<&str>,
    assistant: &impl Fn(&str, &str, Value, (u32, u32)) -> Value,
) {
    let row = if session.is_some() {
        let mut row = assistant(
            "msg_failure",
            "end_turn",
            json!([{"type":"text","text":"Prompt is too long"}]),
            (0, 0),
        );
        row["isApiErrorMessage"] = true.into();
        row["apiErrorStatus"] = 400.into();
        row
    } else {
        json!({"type":"result","subtype":"error_during_execution","is_error":true,"api_error_status":400})
    };
    writeln!(output, "{row}").unwrap();
    output.flush().unwrap();
}
