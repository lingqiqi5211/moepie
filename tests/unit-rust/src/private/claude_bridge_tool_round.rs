use super::*;
use crate::{
    claude_bridge::{ChildProxy, Mode, Proxy, runs::Runs},
    session::SessionKey,
};
use futures_util::future::BoxFuture;
use moepie_core::{
    accounts::{AccountKey, claude::Run},
    logins,
};
use moepie_protocol::{
    Protocol,
    ir::{Role, Turn},
    request,
};
use std::time::Duration;
use tokio::sync::mpsc;

struct UnusedProxy;

impl Proxy for UnusedProxy {
    fn resolve<'a>(
        &'a self,
        _: &'a Run,
    ) -> BoxFuture<'a, Result<Box<dyn ChildProxy>, logins::Error>> {
        panic!("checking a parked run must not resolve another proxy")
    }
}

fn continuation_for(generation: u64, session: u8) -> Invocation {
    let request = request::parse(
        Protocol::Messages,
        br#"{
        "model":"claude-test", "messages":[
            {"role":"user","content":"test"},
            {"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_synthetic","name":"lookup","input":{"item":7}},
                {"type":"tool_use","id":"toolu_other","name":"lookup","input":{"item":8}}]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_synthetic","content":"answer"},
                {"type":"tool_result","tool_use_id":"toolu_other","content":"another answer"}]}],
        "tools":[{"name":"lookup","input_schema":{"type":"object"}}]
    }"#,
    )
    .unwrap();
    Invocation {
        mode: Mode::Interactive,
        account: AccountKey {
            provider: "claude".into(),
            id: "a".into(),
        },
        user: "synthetic@example.invalid".into(),
        model: "claude-test".into(),
        session: SessionKey {
            scope: [0; 32],
            conversation: [session; 32],
            lead: None,
            lead_scope: None,
        },
        generation,
        runs_most: 0,
        proxy: Arc::new(UnusedProxy),
        request,
        tool_result_ids: vec!["toolu_synthetic".into(), "toolu_other".into()],
        stream: true,
        deadline: Instant::now() + Duration::from_secs(10),
    }
}

fn followup_after_tools() -> Invocation {
    let mut call = continuation_for(7, 1);
    call.request.turns.extend([
        Turn {
            role: Role::Assistant,
            parts: vec![Content::Text("synthetic earlier reply".into()).into()],
        },
        Turn {
            role: Role::User,
            parts: vec![Content::Text("synthetic new question".into()).into()],
        },
    ]);
    call
}

#[test]
fn interactive_followup_renders_completed_tool_history() {
    let call = followup_after_tools();
    let input = super::super::interactive::prompt(&call.request, false).unwrap();
    let input = input.as_str().unwrap();
    assert!(input.contains("lookup") && input.contains("toolu_synthetic"));
    assert!(input.contains("another answer"));
    assert!(input.ends_with("synthetic new question"));
}

#[test]
fn completed_tool_images_are_pasted_once_and_not_serialized_into_the_text() {
    let mut call = followup_after_tools();
    let Content::Result { parts, .. } = &mut call.request.turns[2].parts[0].content else {
        panic!("expected tool result")
    };
    parts.push(
        Content::Image {
            url: "data:image/png;base64,cmVk".into(),
            detail: String::new(),
        }
        .into(),
    );
    let input = super::super::interactive::prompt(&call.request, false).unwrap();
    let parts = input.as_array().unwrap();
    assert_eq!(parts.len(), 3);
    assert!(
        parts[0]["text"]
            .as_str()
            .unwrap()
            .contains("toolu_synthetic")
    );
    assert!(!parts[0]["text"].as_str().unwrap().contains("cmVk"));
    assert_eq!(parts[1]["source"]["data"], "cmVk");
    assert!(
        parts[2]["text"]
            .as_str()
            .unwrap()
            .ends_with("synthetic new question")
    );
    let fork = super::super::interactive::prompt(&call.request, true).unwrap();
    assert!(fork.as_str().unwrap().ends_with("synthetic new question"));
    assert!(!fork.to_string().contains("cmVk"));
}

#[test]
fn print_followup_renders_completed_tool_history() {
    let call = followup_after_tools();
    let input = super::super::launch::print_input(&call, false).unwrap();
    let row: Value = serde_json::from_slice(&input).unwrap();
    let parts = row["message"]["content"].as_array().unwrap();
    assert!(parts.iter().all(|part| part["type"] == "text"));
    let history = row.to_string();
    assert!(history.contains("lookup") && history.contains("toolu_synthetic"));
    assert!(history.contains("another answer"));
    assert_eq!(parts.last().unwrap()["text"], "synthetic new question");
}

#[test]
fn raw_tool_results_are_distinguished_from_completed_history_in_each_protocol() {
    use super::super::tool_result_ids;
    for (protocol, field, call, result, answer, next) in [
        (
            Protocol::Messages,
            "messages",
            json!({"role":"assistant","content":[{"type":"tool_use","id":"tool_1"}]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"tool_1"},{"type":"text","text":"note"}]}),
            json!({"role":"assistant","content":"done"}),
            json!({"role":"user","content":"next"}),
        ),
        (
            Protocol::Chat,
            "messages",
            json!({"role":"assistant","tool_calls":[{"id":"tool_1"}]}),
            json!({"role":"tool","tool_call_id":"tool_1"}),
            json!({"role":"assistant","content":"done"}),
            json!({"role":"user","content":"next"}),
        ),
        (
            Protocol::Responses,
            "input",
            json!({"type":"function_call","call_id":"tool_1"}),
            json!({"type":"function_call_output","call_id":"tool_1"}),
            json!({"type":"message","role":"assistant"}),
            json!({"type":"message","role":"user"}),
        ),
        (
            Protocol::Gemini,
            "contents",
            json!({"role":"model","parts":[{"functionCall":{"id":"tool_1"}}]}),
            json!({"role":"user","parts":[{"functionResponse":{"id":"tool_1"}}]}),
            json!({"role":"model","parts":[{"text":"done"}]}),
            json!({"role":"user","parts":[{"text":"next"}]}),
        ),
    ] {
        let extract = |turns: Value| {
            tool_result_ids(protocol, json!({(field): turns}).to_string().as_bytes())
        };
        assert!(extract(json!([next])).is_empty(), "{protocol:?}");
        assert_eq!(extract(json!([call, result])), ["tool_1"], "{protocol:?}");
        assert_eq!(extract(json!([result])), [""], "{protocol:?}");
        assert_eq!(extract(json!([call, result, result])), [""], "{protocol:?}");
        assert!(
            extract(json!([call, result, answer, next])).is_empty(),
            "{protocol:?}"
        );
    }
}

#[test]
fn escaped_tool_discriminators_and_ids_are_checked_before_normalization() {
    use super::super::tool_result_ids;
    let escaped = br#"{"m\u0065ssages":[{"role":"assist\u0061nt","content":[{"t\u0079pe":"tool\u005fuse","id":"tool\u005f1"}]},{"role":"user","content":[{"t\u0079pe":"tool\u005fresult","tool_use_i\u0064":"tool\u005f1"}]}]}"#;
    assert_eq!(tool_result_ids(Protocol::Messages, escaped), ["tool_1"]);
    let detached = br#"{"messages":[{"role":"user","content":[{"type":"tool\u005fresult","tool_use_id":"tool\u005f1"}]}]}"#;
    assert_eq!(tool_result_ids(Protocol::Messages, detached), [""]);
    let normal = br#"{"messages":[{"role":"user","content":[{"type":"text","text":"\u4e2d\u6587 tool_result"}]}]}"#;
    assert!(tool_result_ids(Protocol::Messages, normal).is_empty());
    let duplicate_field = br#"{"messages":[{"role":"user","content":[{"type":"text","type":"tool_result","tool_use_id":"tool_1"}]}]}"#;
    assert_eq!(tool_result_ids(Protocol::Messages, duplicate_field), [""]);
    let null_result = br#"{"contents":[{"role":"user","parts":[{"functionResponse":null}]}]}"#;
    assert_eq!(tool_result_ids(Protocol::Gemini, null_result), [""]);
}

#[tokio::test]
async fn parked_tool_result_is_one_use_and_bound_to_the_original_live_generation() {
    let table = Parked::default();
    let original = continuation_for(7, 1);
    let scoped = |generation, session| {
        let mut call = continuation_for(generation, session);
        call.proxy = original.proxy.clone();
        call
    };
    let runs = Runs::new(Some(2));
    let pipe = || mpsc::channel(1).0;
    let (active, result) = slot(&runs, &original, original.deadline);
    let active = table.insert(Scope::of(&original), active).unwrap();
    let rejected =
        |call: &Invocation| matches!(table.continue_run(call, pipe()), Continuation::Rejected);
    assert!(rejected(&scoped(8, 1)));
    assert!(rejected(&scoped(7, 2)));
    let mut other_account = scoped(7, 1);
    other_account.account.id = "other-account".into();
    assert!(rejected(&other_account));
    assert!(rejected(&continuation_for(7, 1)));
    let mut changed_history = scoped(7, 1);
    changed_history.request.turns[0].parts[0].content = Content::Text("different history".into());
    assert!(rejected(&changed_history));
    let mut changed_settings = scoped(7, 1);
    changed_settings.request.tools[0].description = "different settings".into();
    assert!(rejected(&changed_settings));
    let mut reordered = scoped(7, 1);
    // The protocol codec can pair the normalized results by call order.
    // The raw order still has to match the outstanding calls.
    reordered.tool_result_ids.swap(0, 1);
    assert!(rejected(&reordered));
    reordered.tool_result_ids.swap(0, 1);
    reordered.request.turns[2].parts.swap(0, 1);
    assert!(rejected(&reordered));
    let mut repeated = scoped(7, 1);
    repeated.tool_result_ids.push("toolu_other".into());
    assert!(rejected(&repeated));
    let mut missing = scoped(7, 1);
    missing.tool_result_ids.pop();
    assert!(rejected(&missing));
    let mut control = scoped(7, 1);
    control.request.turns[2]
        .parts
        .push(Content::Text("unsafe\x1b".to_string()).into());
    assert!(rejected(&control));
    let Continuation::Resumed(ticket) = table.continue_run(&original, pipe()) else {
        panic!("valid live continuation was not resumed");
    };
    let results = result.await.unwrap().results;
    assert_eq!(results["toolu_synthetic"]["content"][0]["text"], "answer");
    assert_eq!(
        results["toolu_other"]["content"][0]["text"],
        "another answer"
    );
    assert!(rejected(&original));
    drop(active);
    drop(ticket);
    runs.shutdown().await;
}

fn slot(runs: &Runs, original: &Invocation, due: Instant) -> (Slot, oneshot::Receiver<Resume>) {
    let mut pending = PendingTools::default();
    for id in &original.tool_result_ids {
        pending.register(&original.request, id, "lookup").unwrap();
    }
    let (resume, receiver) = oneshot::channel();
    let ticket = runs
        .start(
            original.account.clone(),
            original.deadline,
            |cancel| async move {
                cancel.wait().await;
            },
        )
        .unwrap();
    (
        Slot {
            nonce: logins::nonce().unwrap(),
            due,
            ids: original.tool_result_ids.clone(),
            history: History::of(&original.request.turns[..2]),
            settings: Settings::of(&original.request),
            proxy: Arc::downgrade(&original.proxy),
            pending,
            ticket,
            resume,
        },
        receiver,
    )
}

#[tokio::test(start_paused = true)]
async fn a_normal_parking_timeout_can_be_rebuilt_once_in_its_own_scope() {
    let table = Parked::default();
    let runs = Runs::new(Some(1));
    let original = continuation_for(7, 1);
    let due = Instant::now() + Duration::from_secs(1);
    let (expired, waiting) = slot(&runs, &original, due);
    let mut parking = table.insert(Scope::of(&original), expired).unwrap();
    assert!(tokio::time::timeout_at(due, waiting).await.is_err());
    parking.expired = true;
    drop(parking);
    let pipe = || mpsc::channel(1).0;
    let other = continuation_for(8, 1);
    assert!(matches!(
        table.continue_run(&other, pipe()),
        Continuation::Rejected
    ));
    let mut changed = continuation_for(7, 1);
    changed.request.turns[0].parts[0].content = Content::Text("tampered history".into());
    assert!(matches!(
        table.continue_run(&changed, pipe()),
        Continuation::Rejected
    ));
    assert!(matches!(
        table.continue_run(&original, pipe()),
        Continuation::Restart(Some(_))
    ));
    assert!(matches!(
        table.continue_run(&original, pipe()),
        Continuation::Rejected
    ));
    runs.shutdown().await;
}

#[tokio::test]
async fn an_interrupted_parked_process_cannot_be_rebuilt_on_the_same_host() {
    let table = Parked::default();
    let runs = Runs::new(Some(1));
    let original = continuation_for(7, 1);
    let (active, waiting) = slot(&runs, &original, original.deadline);
    let parking = table.insert(Scope::of(&original), active).unwrap();
    drop(waiting);
    drop(parking);
    let pipe = || mpsc::channel(1).0;
    assert!(matches!(
        table.continue_run(&original, pipe()),
        Continuation::Rejected
    ));
    assert!(matches!(
        Parked::default().continue_run(&original, pipe()),
        Continuation::Restart(None)
    ));
    runs.shutdown().await;
}
