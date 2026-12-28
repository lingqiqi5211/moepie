use super::*;
use moepie_protocol::{Protocol, request};

fn tool(name: &str) -> moepie_protocol::ir::Tool {
    moepie_protocol::ir::Tool {
        name: name.into(),
        description: String::new(),
        schema: None,
        strict: None,
        cache: None,
    }
}

fn text(text: &str) -> Part {
    Content::Text(text.into()).into()
}

fn call(id: &str) -> Part {
    Content::Call {
        id: id.into(),
        name: "lookup".into(),
        arguments: "{}".into(),
    }
    .into()
}

fn result(id: &str) -> Part {
    Content::Result {
        call_id: id.into(),
        parts: vec![text(id)],
        failed: false,
    }
    .into()
}

fn turn(role: Role, parts: Vec<Part>) -> Turn {
    Turn { role, parts }
}

/// A completed assistant reply is a candidate boundary for process reuse.
/// The bridge still has to match the prefix and the authorized run scope.
fn next_turn(turns: &[Turn]) -> Option<(&[Turn], &[Turn])> {
    if turns.last()?.role != Role::User {
        return None;
    }
    let last_reply = turns.iter().rposition(|turn| {
        turn.role == Role::Assistant
            && !turn.parts.is_empty()
            && !turn
                .parts
                .iter()
                .any(|part| matches!(part.content, Content::Call { .. }))
    })?;
    let (prefix, tail) = turns.split_at(last_reply + 1);
    let mut calls = HashMap::new();
    for turn in tail {
        for part in &turn.parts {
            match (&part.content, turn.role) {
                (Content::Call { id, .. }, Role::Assistant) => {
                    if id.is_empty() || calls.insert(id.as_str(), false).is_some() {
                        return None;
                    }
                }
                (Content::Result { call_id, .. }, Role::User) => {
                    let delivered = calls.get_mut(call_id.as_str())?;
                    if std::mem::replace(delivered, true) {
                        return None;
                    }
                }
                (Content::Call { .. } | Content::Result { .. }, _) => return None,
                _ => {}
            }
        }
    }
    calls
        .into_values()
        .all(|delivered| delivered)
        .then_some((prefix, tail))
}

#[test]
fn continues_after_the_last_completed_reply_and_preserves_client_tool_history() {
    let mut turns = vec![
        turn(Role::User, vec![text("first")]),
        turn(Role::Assistant, vec![text("answered")]),
        turn(Role::User, vec![text("second")]),
        turn(Role::Assistant, vec![text("checking"), call("client-call")]),
        turn(Role::User, vec![result("client-call"), text("next")]),
    ];
    let (prefix, tail) = next_turn(&turns).unwrap();
    assert_eq!(prefix.len(), 2);
    assert_eq!(tail.len(), 3);
    assert!(matches!(&tail[1].parts[1].content, Content::Call { id, .. } if id == "client-call"));
    assert!(
        matches!(&tail[2].parts[0].content, Content::Result { call_id, .. } if call_id == "client-call")
    );
    assert!(next_turn(&turns[..1]).is_none());
    assert!(next_turn(&turns[..4]).is_none());
    turns[4].parts.push(result("client-call"));
    assert!(next_turn(&turns).is_none());
    turns[4].parts.pop();
    turns[4].parts[0] = text("no matching result");
    assert!(next_turn(&turns).is_none());
    turns[4].parts[0] = result("from-another-history");
    assert!(next_turn(&turns).is_none());
    turns.swap(3, 4);
    turns.push(turn(Role::User, vec![text("try later")]));
    assert!(next_turn(&turns).is_none());
}

#[test]
fn checks_declared_names_and_choice_before_registering_a_tool() {
    let request = Request {
        tools: vec![tool("lookup"), tool("list")],
        choice: Some(Choice::Named("lookup".into())),
        ..Default::default()
    };
    let mut pending = PendingTools::default();
    assert_eq!(
        pending.register(&request, "first", "read_local_file"),
        Err(CallError::Undeclared)
    );
    assert_eq!(
        pending.register(&request, "first", "list"),
        Err(CallError::Undeclared)
    );
    assert_eq!(
        pending.register(&request, "", "lookup"),
        Err(CallError::MissingId)
    );
    assert_eq!(pending.register(&request, "first", "lookup"), Ok(()));
    assert_eq!(
        pending.register(&request, "first", "lookup"),
        Err(CallError::Duplicate)
    );
    let request = Request {
        choice: Some(Choice::None),
        ..request
    };
    assert_eq!(
        pending.register(&request, "second", "lookup"),
        Err(CallError::Undeclared)
    );
}

#[test]
fn claims_out_of_order_results_without_mixing_user_words_or_media() {
    let request = request::parse(Protocol::Messages, br#"{
        "model":"claude-test",
        "tools":[{"name":"lookup","input_schema":{"type":"object"}}],
        "messages":[
            {"role":"user","content":"Find two items"},
            {"role":"assistant","content":[
                {"type":"tool_use","id":"first","name":"lookup","input":{}},
                {"type":"tool_use","id":"second","name":"lookup","input":{}}]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"second","is_error":true,"content":"not found"},
                {"type":"tool_result","tool_use_id":"first","content":[
                    {"type":"image","source":{"type":"base64","media_type":"image/png","data":"c3ludGhldGlj"}}]},
                {"type":"text","text":"Keep the first item"}]}
        ]
    }"#).unwrap();
    let mut pending = PendingTools::default();
    pending.register(&request, "first", "lookup").unwrap();
    pending.register(&request, "second", "lookup").unwrap();
    let reply = pending.claim(&request.turns).unwrap();
    assert_eq!(reply.results.len(), 2);
    assert!(
        matches!(&reply.results[0].content, Content::Result { call_id, failed: true, parts } if call_id == "second" && matches!(&parts[0].content, Content::Text(s) if s == "not found"))
    );
    assert!(
        matches!(&reply.results[1].content, Content::Result { call_id, failed: false, parts } if call_id == "first" && matches!(&parts[0].content, Content::Image { url, .. } if url == "data:image/png;base64,c3ludGhldGlj"))
    );
    assert_eq!(reply.user.len(), 1);
    assert!(matches!(&reply.user[0].content, Content::Text(s) if s == "Keep the first item"));
    assert!(pending.claim(&request.turns).is_none());
    assert_eq!(
        pending.register(&request, "second", "lookup"),
        Err(CallError::Duplicate)
    );
}

#[test]
fn a_foreign_or_duplicate_result_never_consumes_a_valid_call() {
    let request = Request {
        tools: vec![tool("lookup")],
        ..Default::default()
    };
    let mut pending = PendingTools::default();
    pending.register(&request, "ours", "lookup").unwrap();
    pending.register(&request, "later", "lookup").unwrap();
    for other in ["foreign", "ours"] {
        let wrong = [
            turn(Role::Assistant, vec![call("ours")]),
            turn(Role::User, vec![result("ours"), result(other)]),
        ];
        assert!(pending.claim(&wrong).is_none());
    }
    let valid = [
        turn(Role::Assistant, vec![call("ours")]),
        turn(Role::User, vec![result("ours")]),
    ];
    assert_eq!(pending.claim(&valid).unwrap().results.len(), 1);
    assert!(pending.claim(&valid).is_none());
    let later = [
        turn(Role::Assistant, vec![call("later")]),
        turn(Role::User, vec![result("later")]),
    ];
    assert_eq!(pending.claim(&later).unwrap().results.len(), 1);
}
