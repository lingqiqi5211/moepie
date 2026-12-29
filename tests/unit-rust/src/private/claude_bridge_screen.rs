use super::*;

#[test]
fn terminal_prompt_requires_the_live_input_between_two_rules() {
    let mut screen = Screen::new();
    screen.receive("text containing ❯ is not a prompt\r\n".as_bytes());
    assert_eq!(screen.prompt(&[]), Prompt::Drawing);
    let rendered = "\x1b[2J\x1b[H────────\r\n\x1b[32m❯\x1b[0m\r\n────────\r\n";
    for byte in rendered.as_bytes() {
        screen.receive(&[*byte]);
    }
    assert_eq!(screen.prompt(&[]), Prompt::Ready);
    screen.receive(b"\x1b[2;1H\x1b[KSelect login method");
    assert_eq!(
        screen.prompt(&[]),
        Prompt::Blocked("Claude Code requires sign-in before opening its prompt")
    );
}

#[test]
fn terminal_tracks_fragmented_image_numbers_and_digit_only_repaints() {
    let mut screen = Screen::new();
    screen.receive(b"[Image #91]\r\n[Image\x1b[8G#2");
    assert_eq!(screen.paste_markers().0, [91]);
    screen.receive(b"]");
    assert_eq!(screen.paste_markers().0, [91, 2]);
    screen.receive(b"\x1b[2;9H3");
    assert_eq!(screen.paste_markers().0, [91, 3]);
    screen.receive(b"\x1b[2J\x1b[1;118H[Image #4]\x1b]title [Image #96]\x07");
    screen.receive(b"[Pasted text #5 +3 lines]");
    assert_eq!(screen.paste_markers(), (vec![4], vec![5]));
}

#[test]
fn only_complete_image_markers_can_be_mistaken_for_attachment_echoes() {
    let markers = image_numbers("[Image #x] [Image #2] [Image #2] [Image #9] [Image #7 [Image #");
    assert_eq!(markers.collect::<Vec<_>>(), [2, 2, 9]);
    let mut screen = Screen::new();
    screen.receive(b"\x1b[H\r\x1b[2C\x1b[37B[Pasted\x1b[11Gtext\x1b[16G#1\x1b[19G+3\x1b[22Glines]");
    screen.receive(b"\x1b[H\r\x1b[27C\x1b[37B[Image\x1b[35G#2]");
    assert_eq!(screen.paste_markers(), (vec![2], vec![1]));
    // A column jump leaves the old 'd' from "[Pasted" in place. The
    // resulting "[Imaged#10]" must not count as an attachment.
    let next = b"\x1b[H\r\x1b[2C\x1b[37B[Image\x1b[10G#10]\x1b[7m \x1b[27m\x1b[40;1H\x1b[38;14H";
    screen.receive(next);
    // The previous attachment is still on the right of the same row.
    assert_eq!(screen.paste_markers(), (vec![2], vec![]));

    // ConPTY clears row 38 after moving the previous text to row 37.
    screen.receive(b"\x1b[37;1H\r\x1b[1B  \x1b[7m \x1b[27m\x1b[K\x1b[40;1H\x1b[38;3H");
    screen.receive(next);
    assert_eq!(screen.paste_markers(), (vec![10], vec![]));
}

#[test]
fn a_fragmented_trust_header_waits_for_the_options() {
    let mut screen = Screen::new();
    screen.receive(b"Quick safety check\r\n");
    assert_eq!(screen.prompt(&[]), Prompt::Drawing);
}

#[test]
fn the_live_input_can_have_a_placeholder() {
    let mut screen = Screen::new();
    screen.receive("────────\r\n❯\u{a0}Try \"refactor\"\r\n────────\r\n".as_bytes());
    assert_eq!(screen.prompt(&[]), Prompt::Ready);
}

#[test]
fn answers_fragmented_terminal_queries_and_ignores_them_in_strings() {
    let mut screen = Screen::new();
    screen.receive(b"\x1b[2;3H\x1b[6");
    assert!(screen.take_answers().is_empty());
    screen.receive(b"n\x1b[c\x1b]title \x1b[6n\x07");
    assert_eq!(screen.take_answers(), b"\x1b[2;3R\x1b[?1;2c");
    assert!(screen.take_answers().is_empty());
}

#[test]
fn only_an_explicitly_selected_trust_option_can_be_confirmed() {
    let mut screen = Screen::new();
    let path = "/synthetic/private/claude-reply-123";
    screen.receive(
        format!("Quick safety check\r\n{path}\r\n❯ No, exit\r\n  Yes, I trust this folder\r\n")
            .as_bytes(),
    );
    assert_eq!(
        screen.prompt(&[path]),
        Prompt::Trust {
            yes: false,
            path_shown: true
        }
    );
    assert_eq!(
        screen.prompt(&["claude-reply-123"]),
        Prompt::Trust {
            yes: false,
            path_shown: false
        }
    );
    screen.receive(format!("\x1b[2J\x1b[HQuick safety check\r\n{path}\r\n  No, exit\r\n❯ Yes, I trust this folder\r\n").as_bytes());
    assert_eq!(
        screen.prompt(&[path]),
        Prompt::Trust {
            yes: true,
            path_shown: true
        }
    );
    screen.receive(b"\x1b[2J\x1b[HBypass Permissions\r\nI accept\r\n");
    assert_eq!(
        screen.prompt(&[path]),
        Prompt::Blocked("Claude Code asks to enable Bypass Permissions")
    );
}
