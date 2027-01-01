//! Process-wide descriptor budget for a foreground gateway only.
use nix::sys::resource::{Resource::RLIMIT_NOFILE, getrlimit, rlim_t, setrlimit};
use std::io;

struct Restore(Option<(rlim_t, rlim_t)>);

impl Drop for Restore {
    fn drop(&mut self) {
        if let Some((original, raised)) = self.0
            && let Ok((current, hard)) = getrlimit(RLIMIT_NOFILE)
            && current == raised
            && let Err(error) = setrlimit(RLIMIT_NOFILE, original, hard)
        {
            moepie_core::termsafe::diagnostic(format_args!(
                "Could not restore the open file limit: {error}"
            ));
        }
    }
}

/// Call before starting threads, after running any host commands. Drop after
/// the listener and its runtime close, before executing the exit signal shell.
pub fn raise_file_limit(cap: Option<u32>) -> io::Result<impl Drop> {
    let (soft, hard) = getrlimit(RLIMIT_NOFILE)?;
    let target = cap.map_or(hard, |n| hard.min(rlim_t::from(n)));
    if target <= soft {
        return Ok(Restore(None));
    }
    setrlimit(RLIMIT_NOFILE, target, hard)?;
    Ok(Restore(Some((soft, target))))
}
