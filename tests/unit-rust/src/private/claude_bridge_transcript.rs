use super::*;
use serde_json::json;
use std::io::Write;

fn attachment(data: &str) -> Value {
    json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}})
}

fn user_row(content: &Value, ids: &[usize]) -> Row {
    serde_json::from_value(json!({
        "type":"user", "sessionId":"session", "imagePasteIds":ids,
        "promptId":"847e38d8-73f7-44f5-8b6a-69b69f224677", "message":{"content":content}
    }))
    .unwrap()
}

#[test]
fn collapsed_paste_is_exact_and_confined_to_interactive_input() {
    let expected = json!("look\ncarefully\nat this\ntext");
    let shown = "\n\n<pasted_content id=\"a8af\">\nlook\ncarefully\nat this\ntext\n</pasted_content id=\"a8af\">\n";
    let paste = Paste::default();
    let mut check = pasted::Check::default();
    let row = user_row(&json!(shown), &[]);
    assert!(check.user(&row, &expected, Some(&paste)));
    assert!(!check.user(&row, &expected, None));
    for changed in [
        shown.replacen("a8af", "bbae", 1),
        shown.replace("this", "other"),
        format!("{shown}and more"),
    ] {
        assert!(!check.user(&user_row(&json!(changed), &[]), &expected, Some(&paste)));
    }
}

#[test]
fn pasted_image_markers_must_match_both_the_screen_and_the_actual_blocks() {
    let red = attachment("cmVk");
    let blue = attachment("Ymx1ZQ==");
    let expected = json!([{"type":"text","text":"look:\n"}, red,
        {"type":"text","text":"user [Image #9] text\n"}, blue, {"type":"text","text":"now"}]);
    let paste = Paste {
        numbers: vec![2, 10],
        paths: vec!["first".into(), "second".into()],
    };
    let text = "\n\n<pasted_content id=\"5f26\">\nlook:\n</pasted_content id=\"5f26\">\n\n[Image #2] user [Image #9] text\n[Image #10] now";
    let shown = json!([{"type":"text","text":text}, red, blue]);
    let accepts = |content: &Value, ids: &[usize]| {
        pasted::Check::default().user(&user_row(content, ids), &expected, Some(&paste))
    };
    assert!(accepts(&shown, &[2, 10]));
    let mut extra = shown.clone();
    extra[0]["text"] = json!(format!("{text} and more"));
    assert!(!accepts(&extra, &[2, 10]));
    for ids in [&[2, 3][..], &[2], &[10, 2], &[]] {
        assert!(!accepts(&shown, ids));
    }
    let mut bad = shown.clone();
    bad.as_array_mut().unwrap().swap(1, 2);
    assert!(!accepts(&bad, &[2, 10]));
    bad[0]["text"] = json!(text.replace("#2]", "#10]"));
    assert!(!accepts(&json!([bad[0], red, blue]), &[2, 10]));
    assert!(!accepts(&json!([shown[0], red]), &[2, 10]));
    assert!(!accepts(&json!([shown[0], red, red]), &[2, 10]));
    assert!(!accepts(&json!([shown[0], red, blue, red]), &[2, 10]));
    let pair = json!([red, blue]);
    let adjacent = json!([{"type":"text","text":"[Image #2] [Image #10]"},red,blue]);
    assert!(pasted::Check::default().user(&user_row(&adjacent, &[2, 10]), &pair, Some(&paste)));
}

#[test]
fn scaled_image_needs_a_local_source_for_the_same_prompt_and_paste_path() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    let png = |w: u32| {
        let mut output = Vec::new();
        PngEncoder::new(&mut output)
            .write_image(&vec![123; w as usize], w, 1, ExtendedColorType::L8)
            .unwrap();
        attachment(&STANDARD.encode(output))
    };
    let paste = Paste {
        numbers: vec![1],
        paths: vec!["/private/turn/image-1.png".into()],
    };
    let expected = json!([png(2048)]);
    let row = user_row(
        &json!([{"type":"text","text":"[Image #1]"},png(2000)]),
        &[1],
    );
    let source = json!({"type":"user","sessionId":"session","isMeta":true,"turnCompanion":true,
        "rowSource":"local","promptId":row.prompt_id,
        "message":{"content":[{"type":"text","text":"[Image: source: /private/turn/image-1.png]"}]}});
    let accepts = |meta: Value, expected: &Value| {
        let mut check = pasted::Check::default();
        assert!(!check.user(&row, expected, Some(&paste)));
        check.companion(&serde_json::from_value(meta).unwrap(), Some(&paste))
    };
    assert!(accepts(source.clone(), &expected));
    assert!(!accepts(source.clone(), &json!([png(1024)])));
    for (key, value) in [
        ("rowSource", json!("other")),
        ("turnCompanion", json!(false)),
        ("promptId", json!("elsewhere")),
    ] {
        let mut wrong = source.clone();
        wrong[key] = value;
        assert!(!accepts(wrong, &expected));
    }
    let mut wrong = source;
    wrong["message"]["content"][0]["text"] = json!("[Image: source: /private/other/image-1.png]");
    assert!(!accepts(wrong, &expected));
}

#[tokio::test]
async fn finished_terminal_drains_the_reply_after_an_exact_read_boundary() {
    let storage =
        std::env::temp_dir().join(format!("claude-image-read-{}", logins::nonce().unwrap()));
    fs::create_dir(&storage).unwrap();
    let mut turn = Transcript::new(&storage, &storage).unwrap();
    let path = turn.paths[0].clone();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let content = json!([attachment(&"cmVk".repeat(3000))]);
    let mut row = json!({"type":"user","sessionId":turn.id(),"cwd":storage,"message":{"content":content},"padding":""});
    let padding = 2 * 8192 - row.to_string().len() - 1;
    row["padding"] = json!("p".repeat(padding));
    assert_eq!(row.to_string().len() + 1, 2 * 8192);
    let reply = json!({"type":"assistant","sessionId":turn.id(),"message":{"content":[{"type":"text","text":"final"}]}});
    let end = json!({"type":"system","sessionId":turn.id(),"subtype":"turn_duration"});
    fs::write(&path, format!("{row}\n{reply}\n{end}\n")).unwrap();
    let records = turn.records(&content).await.unwrap();
    assert!(matches!(
        records.as_slice(),
        [Record::Assistant { .. }, Record::Result { .. }]
    ));
    assert!(turn.records(&content).await.unwrap().is_empty());
    drop(turn);
    assert!(!path.exists());
    fs::remove_dir_all(storage).unwrap();
}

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
    let expected = json!("synthetic request");
    assert!(turn.records(&expected).await.unwrap().is_empty());
    assert!(!turn.verified);
    writeln!(file, "\n{correct}").unwrap();
    let records = turn.records(&expected).await.unwrap();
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
