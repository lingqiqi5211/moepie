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
