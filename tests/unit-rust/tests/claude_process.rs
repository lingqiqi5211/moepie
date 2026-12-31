//! The two private copies of this executable serve as native stand-ins. The
//! Cargo test executable itself only accepts test selections.
#[path = "claude/account_fixture.rs"]
mod accounts;
#[path = "claude/process_cases.rs"]
mod cases;
#[path = "claude/process_images.rs"]
mod images;
#[path = "claude/process_program.rs"]
mod program;
#[path = "claude/bridge_tool_fixture.rs"]
mod tools;
#[cfg(windows)]
#[path = "claude/windows_input.rs"]
mod windows_input;

use accounts::{put, row, setup};
use std::{env, ffi::OsString, panic, process::ExitCode};

#[derive(Clone, Copy)]
enum Case {
    Tools { print: bool },
    Resume { print: bool },
    Quota { print: bool },
    QuotaCards,
    Disconnect,
    McpFirst,
    Images,
}

const CASES: [(&str, Case); 10] = [
    (
        "print_tools_roundtrip_and_cleanup",
        Case::Tools { print: true },
    ),
    (
        "interactive_pty_tools_roundtrip_and_cleanup",
        Case::Tools { print: false },
    ),
    (
        "print_resumes_after_reaping_the_previous_child",
        Case::Resume { print: true },
    ),
    (
        "interactive_pty_resumes_after_reaping_the_previous_child",
        Case::Resume { print: false },
    ),
    (
        "print_quota_routes_to_the_other_account",
        Case::Quota { print: true },
    ),
    (
        "interactive_pty_quota_routes_to_the_other_account",
        Case::Quota { print: false },
    ),
    (
        "f1a_d2_claude_quota_cards_use_pinned_stub",
        Case::QuotaCards,
    ),
    ("print_client_disconnect_reaps_the_child", Case::Disconnect),
    ("interactive_pty_mcp_before_transcript", Case::McpFirst),
    (
        "interactive_pty_pastes_images_in_order_and_resumes",
        Case::Images,
    ),
];

async fn exercise(case: Case) {
    match case {
        Case::Tools { print } => {
            tools::roundtrip(print, |root| program::install(root, print)).await
        }
        Case::Resume { print } => cases::resume(print).await,
        Case::Quota { print } => cases::quota(print).await,
        Case::QuotaCards => cases::quota_cards().await,
        Case::Images => cases::images().await,
        Case::Disconnect => cases::disconnect().await,
        Case::McpFirst => tools::mcp_before_transcript(|root| program::install(root, false)).await,
    }
}

#[derive(Default)]
struct Selection {
    filters: Vec<String>,
    skips: Vec<String>,
    exact: bool,
    list: bool,
    ignored_only: bool,
}

impl Selection {
    fn parse(args: Vec<OsString>) -> Result<Self, String> {
        let mut args = args
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned());
        let mut selection = Self::default();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--" => {
                    selection.filters.extend(args);
                    break;
                }
                "--exact" => selection.exact = true,
                "--list" => selection.list = true,
                "--ignored" => selection.ignored_only = true,
                "--include-ignored" | "--nocapture" | "--show-output" | "--quiet" | "-q" => (),
                "--skip" => selection
                    .skips
                    .push(args.next().ok_or("missing --skip pattern")?),
                "--test-threads" => {
                    check_threads(&args.next().ok_or("missing --test-threads value")?)?
                }
                _ if arg.starts_with("--skip=") => selection.skips.push(arg[7..].to_owned()),
                _ if arg.starts_with("--test-threads=") => check_threads(&arg[15..])?,
                _ if arg.starts_with('-') => {
                    return Err(format!("unsupported test argument: {arg}"));
                }
                _ => selection.filters.push(arg),
            }
        }
        Ok(selection)
    }

    fn includes(&self, name: &str) -> bool {
        let matches = |pattern: &String| {
            if self.exact {
                name == pattern
            } else {
                name.contains(pattern)
            }
        };
        !self.ignored_only
            && (self.filters.is_empty() || self.filters.iter().any(matches))
            && !self.skips.iter().any(matches)
    }
}

fn check_threads(value: &str) -> Result<(), String> {
    if value.parse::<usize>().is_ok_and(|count| count > 0) {
        Ok(())
    } else {
        Err(format!("invalid --test-threads value: {value}"))
    }
}

fn main() -> ExitCode {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    if let Some(exit) = program::dispatch(&args) {
        return exit;
    }
    let selection = match Selection::parse(args) {
        Ok(selection) => selection,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let selected = CASES
        .into_iter()
        .filter(|(name, _)| selection.includes(name));
    if selection.list {
        for (name, _) in selected {
            println!("{name}: test");
        }
        return ExitCode::SUCCESS;
    }
    let (mut passed, mut failed) = (0, 0);
    for (name, case) in selected {
        let outcome = panic::catch_unwind(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(exercise(case));
        });
        if outcome.is_ok() {
            passed += 1;
            println!("test {name} ... ok");
        } else {
            failed += 1;
            println!("test {name} ... FAILED");
        }
    }
    let (status, code) = if failed == 0 {
        ("ok", 0)
    } else {
        ("FAILED", 101)
    };
    let filtered = CASES.len() - passed - failed;
    println!(
        "test result: {status}. {passed} passed; {failed} failed; 0 ignored; 0 measured; {filtered} filtered out"
    );
    ExitCode::from(code)
}
