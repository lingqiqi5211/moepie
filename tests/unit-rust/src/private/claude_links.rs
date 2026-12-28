use super::{Error, LinkOutput, link_failure};

#[test]
fn short_link_diagnostics_never_authorize_a_paste_or_replace_another_error() {
    for text in [
        "https://claude.ai/oauth/authorize?z-a1_b-C",
        "\x1b[36mhttps://claude.ai/oauth/authorize?z-a1_b-C\x1b[0m\nnext\n",
    ] {
        for pipe in 0..2 {
            let mut output = [LinkOutput::default(), LinkOutput::default()];
            for b in text.bytes() {
                assert!(output[pipe].read(Some(b)).unwrap().is_none());
            }
            for error in [Error::Timeout, Error::Refused] {
                assert_eq!(link_failure(error, &output), Error::ClaudeShortLink);
            }
            for error in [Error::Callback, Error::Storage, Error::Canceled] {
                assert_eq!(link_failure(error, &output), error);
            }
        }
    }
}

#[test]
fn unrelated_output_keeps_the_original_login_failure() {
    for text in [
        "",
        "https://claude.ai.example.invalid/oauth/authorize?z-example",
        "https://claude.ai/oauth/authorize?z-",
        "https://claude.ai/oauth/authorize?z-example&state=another",
        "https://claude.ai/oauth/authorize?z-example#another",
        "https://claude.ai/oauth/authorize?z-example%20",
        "https://claude.ai/oauth/authorize?z-example=",
    ] {
        let mut output = [LinkOutput::default(), LinkOutput::default()];
        for b in text.bytes() {
            assert!(output[0].read(Some(b)).unwrap().is_none());
        }
        assert!(output[0].read(None).unwrap().is_none());
        for error in [Error::Timeout, Error::Refused] {
            assert_eq!(link_failure(error, &output), error);
        }
    }
}
