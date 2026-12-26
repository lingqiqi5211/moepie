use super::*;
use envelopes::ASK;

fn check_trial(message: &str, restore: bool) {
    let r = route(Chat);
    let first = Budget::default().decide(
        r,
        Sent {
            chat_only: true,
            translated_turn: true,
            ..sent(br#"{"reasoning_effort":"high","tools":[{}]}"#)
        },
        err("tools with reasoning_effort are not supported, set reasoning_effort to 'none'"),
    );
    assert_eq!(body(&first)["reasoning_effort"], "none");
    let trial = Sent {
        translated_turn: true,
        ..sent(first.body.as_ref().unwrap())
    };
    for d in [
        first.next.decide(r, trial, err(message)),
        first.next.stream(
            r,
            trial,
            Refusal {
                message,
                status: 502,
            },
            None,
        ),
    ] {
        assert_eq!(d.restore_tools_error, restore, "{message}");
        assert!(d.body.is_none(), "{message}");
        assert_eq!(d.now.contains(&Fact::Off), restore, "{message}");
        assert_eq!(d.next.attempts(), 1);
    }
}
#[test]
fn trial_needs_enabled() {
    check_trial("thinking.type must be enabled", true);
}
#[test]
fn trial_gemini() {
    check_trial("thinking level none is not supported", true);
}
#[test]
fn trial_level_guards() {
    for message in [
        r#"{"error":{"param":"priority","message":"Input should be 'low', 'medium' or 'high'"}}"#,
        "Invalid tool schema: priority must be low, medium, or high",
        "Unsupported shipping priority low, high",
        "invalid priority, expected one of low, medium, high",
        r#"{"param":"priority","message":"Invalid 'none', use low, high"}"#,
    ] {
        check_trial(message, false);
    }
    for message in [
        r#"{"error":{"param":"reasoning_effort","message":"Input should be 'low', 'medium' or 'high'"}}"#,
        r#"{"error":{"message":"reasoning_effort must be one of: low, medium, high"}}"#,
        "reasoning effort options low, medium, high",
        "Invalid reasoning effort, use low, medium, high",
        "Invalid 'none', use low, high",
        r#"{"param":"reasoning_effort","message":"Unsupported value, use low, high"}"#,
        "Invalid thinking level, use low, high",
        "expected one of low, medium, high",
    ] {
        check_trial(message, true);
    }
}
#[test]
fn long_targeted_limits() {
    for mut issue in [
        json!({"param":"max_tokens"}),
        json!({"loc":["body","max_tokens"]}),
    ] {
        for message in ["The requested output token budget exceeds the configured deployment ceiling for this workspace and model tier; please reduce it to at most 8192".to_owned(),
            "说明".repeat(50)+" requested 16384, request_id 1234, error code 1210, allowed 9000 or 8192 (2013)"] {
            issue["message"]=message.into();
            let raw=json!({"error":issue}).to_string();
            for filled in [Some("max_tokens"),None] {
                let d=Budget::default().decide(route(Chat),Sent{filled,..sent(ASK.as_bytes())},err(&raw));
                assert_eq!(d.now,[Fact::Output(8192)],"{raw}");
                assert_eq!(body(&d),json!({"max_tokens":8192}));
            }
        }
    }
}
