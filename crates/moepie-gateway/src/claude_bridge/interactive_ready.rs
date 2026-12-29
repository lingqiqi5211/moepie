use super::{
    StartError,
    launch::Workspace,
    native::Fault,
    screen::{Prompt, Screen},
    transcript::config_path,
};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::{Instant, sleep_until},
};

const TRUST_SETTLE: Duration = Duration::from_millis(300);
const MOVE_INTERVAL: Duration = Duration::from_secs(1);

pub(super) async fn ready(
    stdin: &mut (impl AsyncWrite + Unpin),
    stdout: &mut (impl AsyncRead + Unpin),
    workspace: Option<&Workspace>,
) -> Result<(), Fault> {
    let actual = workspace.map(|work| config_path(work.real_path().to_path_buf()));
    let paths = if let Some(guest) = workspace.and_then(Workspace::guest_path) {
        [Some(guest), None]
    } else {
        [workspace.map(Workspace::path), actual.as_deref()]
    };
    let paths: Vec<_> = paths
        .into_iter()
        .flatten()
        .filter_map(|path| path.to_str())
        .collect();
    let mut screen = Screen::new();
    let mut choice = Trust::default();
    let mut bytes = [0; 4096];
    let mut wake = None;
    loop {
        let timer = async {
            match wake {
                Some(at) => sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            read = stdout.read(&mut bytes) => {
                let read = read?;
                if read == 0 {
                    return Err(unavailable("Claude Code ended before showing its interactive prompt"));
                }
                screen.receive(&bytes[..read]);
            }
            () = timer => {}
        }
        let prompt = screen.prompt(&paths);
        if let Prompt::Blocked(why) = prompt {
            return Err(unavailable(why));
        }
        if let Prompt::Trust { path_shown, .. } = prompt
            && (!path_shown || !workspace.is_some_and(Workspace::unchanged) || choice.confirmed)
        {
            return Err(unavailable(
                "Claude Code asks to trust a folder the bridge cannot verify",
            ));
        }
        let answers = screen.take_answers();
        if !answers.is_empty() {
            stdin.write_all(&answers).await?;
        }
        match prompt {
            Prompt::Ready => return Ok(()),
            Prompt::Trust { yes, .. } => {
                let (key, next) = choice.update(yes);
                wake = next;
                if let Some(key) = key {
                    stdin.write_all(key).await?;
                }
                if choice.confirmed {
                    screen = Screen::new();
                }
            }
            Prompt::Drawing => {
                choice.yes_since = None;
                wake = None;
            }
            Prompt::Blocked(_) => unreachable!(),
        }
    }
}

#[derive(Default)]
struct Trust {
    yes_since: Option<Instant>,
    moved: Option<Instant>,
    confirmed: bool,
}

impl Trust {
    fn update(&mut self, yes: bool) -> (Option<&'static [u8]>, Option<Instant>) {
        let now = Instant::now();
        if yes {
            let settled = *self.yes_since.get_or_insert(now) + TRUST_SETTLE;
            if now < settled {
                return (None, Some(settled));
            }
            self.confirmed = true;
            return (Some(b"\r"), None);
        }
        self.yes_since = None;
        let next_move = self.moved.map_or(now, |last| last + MOVE_INTERVAL);
        if now < next_move {
            return (None, Some(next_move));
        }
        self.moved = Some(now);
        (Some(b"\x1b[B"), Some(now + MOVE_INTERVAL))
    }
}

fn unavailable(why: &'static str) -> Fault {
    Fault::Start(StartError::InteractiveUnavailable(why))
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_interactive_ready.rs"]
mod tests;
