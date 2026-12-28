use super::*;
use serde_json::json;
use std::io::Write;

#[test]
fn unsaved_print_transcript_is_removed_after_a_verified_user_turn() {
    let storage = std::env::temp_dir().join(format!(
        "claude-transcript-test-{}",
        logins::nonce().unwrap()
    ));
    fs::create_dir(&storage).unwrap();
    let work = storage.join("work");
    fs::create_dir(&work).unwrap();
    let mut turn = Transcript::new(&storage, &work).unwrap();
    let path = turn.paths[0].clone();
    let project = path.parent().unwrap();
    fs::create_dir_all(project).unwrap();
    let prompt = json!([{"type":"text","text":"synthetic cancelled Print turn"}]);
    let user = json!({"type":"user","sessionId":turn.id(),"cwd":work,"message":{"content":prompt}});
    fs::write(&path, format!("{user}\n")).unwrap();
    assert!(!matches!(
        turn.save(&prompt, "synthetic", |_| false),
        Ok(Some(_))
    ));
    drop(turn);
    let cleaned = !path.exists() && !project.exists();
    fs::remove_dir_all(storage).unwrap();
    assert!(
        cleaned,
        "the verified transcript and empty project remained"
    );
}

#[tokio::test]
async fn transcript_accepts_this_workspace_turn_and_preserves_a_replaced_file() {
    let storage = std::env::temp_dir().join(format!(
        "claude-transcript-test-{}",
        logins::nonce().unwrap()
    ));
    fs::create_dir(&storage).unwrap();
    let work = storage.join("work");
    fs::create_dir(&work).unwrap();
    let mut turn = Transcript::new(&storage, &work).unwrap();
    let path = turn.paths[0].clone();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let execute = |kind: &str, session: &str, message: Value| json!({"type":kind,"sessionId":session,"cwd":work,"message":message});
    let wrong = execute("assistant", "different-session", json!({"content":[]}));
    let early = execute("assistant", turn.id(), json!({"content":[]}));
    let prompt = execute("user", turn.id(), json!({"content":"synthetic request"}));
    let correct = execute(
        "assistant",
        turn.id(),
        json!({"content":[{"type":"text","text":"the reply"}]}),
    );
    let mut file = fs::File::create(&path).unwrap();
    writeln!(file, "{wrong}\n{early}").unwrap();
    write!(file, "{prompt}").unwrap();
    assert!(turn.records("synthetic request").await.unwrap().is_empty());
    assert!(!turn.verified);
    writeln!(file, "\n{correct}").unwrap();
    let records = turn.records("synthetic request").await.unwrap();
    assert!(
        matches!(records.as_slice(), [Record::Assistant { message, .. }] if message["content"][0]["text"] == "the reply")
    );
    drop(file);
    fs::rename(&path, path.with_extension("previous")).unwrap();
    fs::write(&path, b"replacement").unwrap();
    drop(turn);
    assert_eq!(fs::read(&path).unwrap(), b"replacement");
    fs::remove_dir_all(storage).unwrap();
}
