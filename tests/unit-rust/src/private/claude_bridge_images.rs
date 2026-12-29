use super::*;
use serde_json::json;
use std::{fs, path::Path};

fn workspace() -> Arc<Workspace> {
    let name = format!("claude-paste-test-{}", logins::nonce().unwrap());
    Arc::new(Workspace::create(std::env::temp_dir().join(name)).unwrap())
}

fn image() -> Value {
    block("data:image/png;base64,cmVk").unwrap()
}

#[test]
fn invalid_second_image_drops_only_its_own_files() {
    let work = workspace();
    let good = Files::create(&json!([image()]), &work).ok().unwrap();
    let bad = block("data:image/png;base64,???").unwrap();
    assert!(matches!(
        Files::create(&json!([image(), bad]), &work),
        Err(Fault::Start(_))
    ));
    assert_eq!(fs::read(&good.paths[0]).unwrap(), b"red");
    assert_eq!(fs::read_dir(work.path()).unwrap().count(), 1);
    let path = good.paths[0].clone();
    drop(good);
    assert!(!Path::new(&path).parent().unwrap().exists());
    assert_eq!(fs::read_dir(work.path()).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn unread_images_stay_with_the_workspace_until_the_guest_stops() {
    let work = workspace();
    let create = || Files::create(&json!([image()]), &work).ok().unwrap();
    let waiting = create();
    let consumed = create();
    let pending = waiting.paths[0].clone();
    let verified = consumed.paths[0].clone();
    work.guest_owns_workspace(true);
    drop(waiting);
    consumed.consumed();
    assert_eq!(fs::read(&pending).unwrap(), b"red");
    assert!(!Path::new(&verified).exists());
    assert!(!work.reusable());
    work.guest_owns_workspace(false);
    drop(work);
    assert!(!Path::new(&pending).exists());
}

#[tokio::test(start_paused = true)]
async fn repainting_a_folded_tag_does_not_acknowledge_the_next_paste() {
    // Claude Code 2.1.358 on ConPTY. The first paste scrolls up one row
    // while the old row is still visible. Split between the two literal 9s.
    for (text, next) in [
        ("again [Image #9] twice [Image #9]\n", 10),
        ("again [Image #9]\nextra\ntwice [Image #9]\n\n", 4),
    ] {
        let work = workspace();
        let prompt = json!([image(), {"type":"text","text":text}, image()]);
        let files = Files::create(&prompt, &work).ok().unwrap();
        let (progress, seen) = watch::channel(Markers::default());
        let mut output = Vec::new();
        let write = paste(&mut output, &prompt, Some(&files), Some(seen));
        tokio::pin!(write);
        assert!(futures_util::poll!(&mut write).is_pending());
        let mut screen = Screen::new();
        screen.receive(b"\x1b[38;3H[Pasted text #1 +3 lines][Image #2]");
        progress.send(screen.paste_markers()).unwrap();
        assert!(futures_util::poll!(&mut write).is_pending());
        if next == 10 {
            screen.receive(b"\x1b[37;3H[Pasted text #1 +3 lines][Image #2] again [Image #9]");
            assert_eq!(screen.paste_markers(), (vec![2, 9, 2], vec![1, 1]));
            progress.send(screen.paste_markers()).unwrap();
            assert!(futures_util::poll!(&mut write).is_pending());
            screen.receive(b" twice [Image #9]\x1b[K\r\x1b[1B  \x1b[K");
        } else {
            screen.receive(b"\x1b[38;38H [Pasted text #3 +4 lines]");
        }
        progress.send(screen.paste_markers()).unwrap();
        assert!(futures_util::poll!(&mut write).is_pending());
        if next == 10 {
            screen.receive(b"\x1b[38;3H[Image\x1b[10G#10]");
        } else {
            screen.receive(b"\x1b[38;64H[Image\x1b[71G#4]");
        }
        progress.send(screen.paste_markers()).unwrap();
        let paste = tokio::time::timeout(Duration::from_secs(1), write)
            .await
            .unwrap()
            .ok()
            .unwrap();
        assert_eq!(paste.numbers, [2, next]);
    }
}

#[tokio::test(start_paused = true)]
async fn the_next_image_waits_for_its_own_echo_and_enter_is_sent_once() {
    for (text, initial, echoes, next) in [
        (
            "compare [Image #2] twice [Image #2]",
            vec![],
            vec![2, 2, 2],
            3,
        ),
        ("explain [Image #N] or [Image #", vec![], vec![2], 3),
        ("两个编号 [Image #8] [Image #9]", vec![], vec![2, 8, 9], 10),
        (
            "again [Image #9] twice [Image #9]",
            vec![],
            vec![2, 9, 9],
            10,
        ),
        ("again [Image #9]", vec![9], vec![9, 2, 9], 10),
    ] {
        let work = workspace();
        let prompt = json!([image(), {"type":"text","text":text}, image()]);
        let files = Files::create(&prompt, &work).ok().unwrap();
        let (progress, seen) = watch::channel((initial.clone(), vec![]));
        let mut output = Vec::new();
        let evidence = {
            let write = paste(&mut output, &prompt, Some(&files), Some(seen));
            tokio::pin!(write);
            assert!(futures_util::poll!(&mut write).is_pending());
            let first = initial.len() + 1;
            progress.send((echoes[..first].to_vec(), vec![])).unwrap();
            assert!(futures_util::poll!(&mut write).is_pending());
            // Split after each literal marker, before the new attachment.
            for end in first + 1..=echoes.len() {
                progress.send((echoes[..end].to_vec(), vec![])).unwrap();
                assert!(futures_util::poll!(&mut write).is_pending());
            }
            let mut final_echo = echoes;
            final_echo.push(next);
            progress.send((final_echo, vec![])).unwrap();
            tokio::time::timeout(Duration::from_secs(1), write)
                .await
                .unwrap()
                .ok()
                .unwrap()
        };
        assert_eq!(evidence.numbers, [2, next]);
        assert_eq!(evidence.paths, files.paths);
        let expected = format!(
            "\x1b[200~{}\x1b[201~\x1b[200~{text}\x1b[201~\x1b[200~{}\x1b[201~\r",
            files.paths[0], files.paths[1]
        );
        assert_eq!(output, expected.as_bytes());
    }
}
