use super::*;
use crate::{
    claude_bridge::{ChildProxy, Mode, Proxy, runs::Runs},
    session::SessionKey,
};
use futures_util::future::BoxFuture;
use moepie_core::accounts::{AccountKey, claude::Run};
use moepie_protocol::{Protocol, ir::Turn, request};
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
    assert!(input.contains("lookup") && input.contains("toolu_synthetic"));
    assert!(input.contains("another answer"));
    assert!(input.ends_with("synthetic new question"));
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
    let slot = |due| {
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
    };
    let (expired, expired_result) = slot(Instant::now());
    let prior = table.insert(Scope::of(&original), expired).unwrap();
    let pipe = || mpsc::channel(1).0;
    assert!(table.continue_run(&original, pipe()).is_none());
    assert!(expired_result.await.is_err());
    let (active, result) = slot(original.deadline);
    let active = table.insert(Scope::of(&original), active).unwrap();
    drop(prior);
    assert!(table.continue_run(&scoped(8, 1), pipe()).is_none());
    assert!(table.continue_run(&scoped(7, 2), pipe()).is_none());
    assert!(
        table
            .continue_run(&continuation_for(7, 1), pipe())
            .is_none()
    );
    let mut changed_history = scoped(7, 1);
    changed_history.request.turns[0].parts[0].content = Content::Text("different history".into());
    assert!(table.continue_run(&changed_history, pipe()).is_none());
    let mut changed_settings = scoped(7, 1);
    changed_settings.request.tools[0].description = "different settings".into();
    assert!(table.continue_run(&changed_settings, pipe()).is_none());
    let mut reordered = scoped(7, 1);
    // The protocol codec can pair the normalized results by call order.
    // The raw order still has to match the outstanding calls.
    reordered.tool_result_ids.swap(0, 1);
    assert!(table.continue_run(&reordered, pipe()).is_none());
    reordered.tool_result_ids.swap(0, 1);
    reordered.request.turns[2].parts.swap(0, 1);
    assert!(table.continue_run(&reordered, pipe()).is_none());
    let mut repeated = scoped(7, 1);
    repeated.tool_result_ids.push("toolu_other".into());
    assert!(table.continue_run(&repeated, pipe()).is_none());
    let mut missing = scoped(7, 1);
    missing.tool_result_ids.pop();
    assert!(table.continue_run(&missing, pipe()).is_none());
    let ticket = table.continue_run(&original, pipe()).unwrap();
    let results = result.await.unwrap().results;
    assert_eq!(results["toolu_synthetic"]["content"][0]["text"], "answer");
    assert_eq!(
        results["toolu_other"]["content"][0]["text"],
        "another answer"
    );
    assert!(table.continue_run(&original, pipe()).is_none());
    drop(active);
    drop(ticket);
    runs.shutdown().await;
}
