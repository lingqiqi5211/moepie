use super::*;
use crate::claude_bridge::{ChildProxy, Proxy, runs::Runs};
use futures_util::future::BoxFuture;
use moepie_core::accounts::claude::Run;
use moepie_protocol::{Protocol, request};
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
    let request = request::parse(Protocol::Messages, br#"{
        "model":"claude-test", "messages":[
            {"role":"user","content":"test"},
            {"role":"assistant","content":[{"type":"tool_use","id":"toolu_synthetic","name":"lookup","input":{"item":7}}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_synthetic","content":"answer"}]}],
        "tools":[{"name":"lookup","input_schema":{"type":"object"}}]
    }"#).unwrap();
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
        stream: true,
        deadline: Instant::now() + Duration::from_secs(10),
    }
}

#[tokio::test]
async fn parked_tool_result_is_one_use_and_bound_to_the_original_live_generation() {
    let table = Parked::default();
    let original = continuation_for(7, 1);
    let runs = Runs::new(Some(2));
    let slot = |due| {
        let mut pending = PendingTools::default();
        pending
            .register(&original.request, "toolu_synthetic", "lookup")
            .unwrap();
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
                calls: HashMap::from([(
                    "toolu_synthetic".into(),
                    Offered {
                        name: "lookup".into(),
                        input: json!({"item":7}),
                    },
                )]),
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
    assert!(
        table
            .continue_run(&continuation_for(8, 1), pipe())
            .is_none()
    );
    assert!(
        table
            .continue_run(&continuation_for(7, 2), pipe())
            .is_none()
    );
    let ticket = table.continue_run(&original, pipe()).unwrap();
    assert_eq!(
        result.await.unwrap().results["toolu_synthetic"]["content"][0]["text"],
        "answer"
    );
    assert!(table.continue_run(&original, pipe()).is_none());
    drop(active);
    drop(ticket);
    runs.shutdown().await;
}
