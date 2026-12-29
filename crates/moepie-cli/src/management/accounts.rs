//! Local interactive client. The explicit registry is filled by the built-in
//! providers as they land. Plugins keep their credentials in their own host.
use super::{SystemClock, failure, invalid};
use moepie_core::{
    accounts::AccountKey,
    logins::{Error, nonce},
};
use moepie_server::{
    live::Runtime,
    management::login::LoginState,
    signin::{Scope, SignIns},
};
use std::{
    future::Future,
    io::{self, BufRead, Read, Write},
    path::Path,
    sync::Arc,
    time::Duration,
};

fn agent(args: &[String]) -> io::Result<&str> {
    match args {
        [add, id]
            if add == "add"
                && !id.is_empty()
                && !id.starts_with('-')
                && !id.chars().any(char::is_whitespace) =>
        {
            Ok(id)
        }
        _ => Err(invalid()),
    }
}
fn problem(e: Error) -> io::Error {
    failure(1, e.to_string())
}
pub(super) fn production(root: &Path, args: &[String], home: &Path) -> io::Result<String> {
    let id = agent(args)?;
    if id == moepie_core::accounts::antigravity::ID
        && let Some(agy) = crate::startup::host_antigravity(home)
    {
        let rt = Runtime::open(root, Arc::new(SystemClock))
            .map_err(|_| problem(Error::Storage))?
            .with_antigravity(agy);
        let registry = moepie_server::signin::Registry::builtins(&rt);
        return interactive(registry.sign_ins(Arc::new(rt)), args);
    }
    if id == moepie_core::accounts::gemini::ID {
        let rt = Runtime::open(root, Arc::new(SystemClock)).map_err(|_| problem(Error::Storage))?;
        let registry = moepie_server::signin::Registry::builtins(&rt);
        return interactive(registry.sign_ins(Arc::new(rt)), args);
    }
    if id == moepie_core::accounts::claude::ID {
        let rt = crate::startup::host_claude(root, home, None)?;
        let registry = moepie_server::signin::Registry::builtins(&rt);
        return interactive(registry.sign_ins(Arc::new(rt)), args);
    }
    if id == moepie_core::accounts::codex::ID
        && let Some(local) = crate::startup::host_codex(home)?
    {
        let rt = Runtime::with_codex(root, Arc::new(SystemClock), local)
            .map_err(|_| problem(Error::Storage))?;
        let registry = moepie_server::signin::Registry::builtins(&rt);
        return interactive(registry.sign_ins(Arc::new(rt)), args);
    }
    run(root, args)
}
pub(super) fn run(root: &Path, args: &[String]) -> io::Result<String> {
    agent(args)?;
    let rt = Runtime::open(root, Arc::new(SystemClock)).map_err(|_| problem(Error::Storage))?;
    interactive(SignIns::new(Arc::new(rt), Default::default()), args)
}
fn interactive(host: SignIns, args: &[String]) -> io::Result<String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut out = io::stdout();
            let result = add(&host, args, &mut out, read_line, tokio::signal::ctrl_c()).await;
            host.shutdown().await;
            result
        })
}
// A terminal read can block indefinitely. Keep it off the runtime and never
// let a pending read hold up the CLI's exit after a loopback callback.
async fn read_line() -> Option<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(callback_line(io::stdin().lock()));
        })
        .ok()?;
    rx.await.ok().flatten()
}
// An empty line is invalid input and prompts again. Only EOF or an input
// failure closes the terminal. Drain oversize lines without buffering the tail.
fn callback_line(mut input: impl BufRead) -> Option<String> {
    const MAX: usize = 16384;
    let mut line = Vec::new();
    let len = input
        .by_ref()
        .take((MAX + 3) as u64)
        .read_until(b'\n', &mut line)
        .ok()?;
    if len == 0 {
        return None;
    }
    if line.ends_with(b"\n") {
        line.pop();
        if line.ends_with(b"\r") {
            line.pop();
        }
    } else if len > MAX {
        input.skip_until(b'\n').ok()?;
    }
    if line.len() > MAX {
        return Some(String::new());
    }
    Some(String::from_utf8(line).unwrap_or_default())
}
#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/signin/terminal.rs"]
mod terminal;
/// Run a parsed `accounts add` against the gateway's adapters. Only the
/// requesting terminal gets the challenge. The result is safe for diagnostics.
pub async fn add<F: Future<Output = Option<String>>>(
    host: &SignIns,
    args: &[String],
    out: &mut impl Write,
    read: impl FnMut() -> F,
    interrupt: impl Future<Output = io::Result<()>>,
) -> io::Result<String> {
    let scope = Scope {
        session: nonce().map_err(problem)?,
        target: AccountKey {
            provider: agent(args)?.into(),
            id: String::new(),
        },
    };
    tokio::pin!(interrupt);
    let a = tokio::select! {
        result = host.add(scope.clone(),None) => result.map_err(problem)?,
        _ = &mut interrupt => return Err(problem(Error::Canceled)),
    };
    let id = &a.login_id;
    let result = tokio::select! {
        result = interact(host,&scope,&a,out,read) => result,
        _ = interrupt => {
            // If commit already won, report its actual outcome.
            host.cancel(&scope,id).map_err(problem)?;
            host.wait_done(&scope,id).await.map_err(problem)?;
            outcome(host,&scope,id)?.ok_or_else(invalid)
        }
    };
    if result.is_err() {
        let _ = host.cancel(&scope, id);
    }
    result
}
fn outcome(host: &SignIns, scope: &Scope, id: &str) -> io::Result<Option<String>> {
    let status = host.status(scope, id).map_err(problem)?;
    match status.state {
        LoginState::Connected => Ok(Some(match host.warning(scope, id).map_err(problem)? {
            Some(warning) => format!("{warning}\n"),
            None => "Signed in.\n".to_owned(),
        })),
        LoginState::Failed => Err(failure(
            1,
            status
                .failure
                .unwrap_or_else(|| Error::Unavailable.to_string()),
        )),
        LoginState::Expired => Err(problem(Error::Expired)),
        LoginState::Canceled => Err(problem(Error::Canceled)),
        LoginState::Pending => Ok(None),
    }
}
async fn interact<F: Future<Output = Option<String>>>(
    host: &SignIns,
    scope: &Scope,
    a: &moepie_server::management::login::AccountLogin,
    out: &mut impl Write,
    mut read: impl FnMut() -> F,
) -> io::Result<String> {
    let id = &a.login_id;
    writeln!(
        out,
        "Open {}",
        a.sign_in_url.as_deref().ok_or_else(invalid)?
    )?;
    if let Some(code) = &a.device_code {
        writeln!(out, "Enter code {code}")?;
    }
    if a.paste_callback {
        writeln!(out, "Paste the complete callback URL and press Enter.")?;
    }
    out.flush()?;
    let mut paste = a.paste_callback;
    let mut input = Box::pin(read_if(paste, &mut read));
    loop {
        if let Some(message) = outcome(host, scope, id)? {
            return Ok(message);
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(100)) => {},
            line = &mut input, if paste => {
                match line {
                    Some(s) if host.submit(scope,id,&s).is_err() => {
                        if !host.status(scope,id).map_err(problem)?.paste_callback {
                            paste = false;
                            continue;
                        }
                        writeln!(out,"Invalid callback. Paste the address for this sign-in.")?;
                        out.flush()?;
                        drop(input);
                        input = Box::pin(read_if(true,&mut read));
                    }
                    None => {
                        let now = host.status(scope,id).map_err(problem)?;
                        if now.paste_callback && (now.callback_blocked.is_some() || now.callback_port.is_none()) {
                            return Err(problem(Error::Canceled));
                        }
                        paste = false;
                    }
                    _ => paste = false,
                }
            }
        }
    }
}
async fn read_if<F: Future<Output = Option<String>>>(
    paste: bool,
    read: &mut impl FnMut() -> F,
) -> Option<String> {
    if paste { read().await } else { None }
}
