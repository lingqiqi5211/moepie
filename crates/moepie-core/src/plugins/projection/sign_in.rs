use super::*;
use crate::{accounts::PluginLapse, fs_store::ExclusiveMarker, plugins::SignIn};
use std::{
    fs::Metadata,
    io::ErrorKind,
    time::{SystemTime, UNIX_EPOCH},
};

fn nanos(time: std::io::Result<SystemTime>) -> Option<u128> {
    Some(time.ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos())
}

fn matches_version(file: &Metadata, version: &rpc::AuthVersion) -> bool {
    if !file.is_file()
        || file.len() != version.size
        || !nanos(file.modified()).is_some_and(|modified| version.modified.parse() == Ok(modified))
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        version.created.is_none()
            && version.inode.as_deref().and_then(|n| n.parse::<u64>().ok()) == Some(file.ino())
    }
    #[cfg(windows)]
    {
        version.inode.is_none()
            && nanos(file.created()).is_some_and(|created| {
                version
                    .created
                    .as_deref()
                    .and_then(|n| n.parse::<u128>().ok())
                    == Some(created)
            })
    }
    #[cfg(not(any(unix, windows)))]
    false
}

fn seat<'a>(
    provider: &'a rpc::Provider,
    notice: &rpc::SignInNotice,
) -> Option<(usize, &'a rpc::Account)> {
    provider.accounts.iter().enumerate().find(|(_, slot)| {
        slot.key == notice.account && !slot.public && slot.seat == notice.proof.seat
    })
}

impl Published {
    /// A model hook can finish before its new seat is published. Leave that
    /// notice on the same host so the next publication can verify its seat.
    pub fn take_sign_in(&self) -> Vec<rpc::SignInNotice> {
        let Some(host) = self
            .providers
            .iter()
            .find_map(|p| self.serving(&p.id).map(|(host, _)| host))
        else {
            return Vec::new();
        };
        host.take_sign_in(|notice| {
            self.serving(&notice.provider)
                .is_some_and(|(_, provider)| seat(provider, notice).is_some())
        })
    }

    /// Apply one observation from the same Bun generation and credential
    /// revision. On a conflict the existing preference file stays in place.
    pub fn note_sign_in(
        self: &Arc<Self>,
        root: &Path,
        clock: Arc<dyn Clock>,
        notice: &rpc::SignInNotice,
    ) -> Result<bool, accounts::Error> {
        let (host, provider) = self
            .serving(&notice.provider)
            .ok_or(accounts::Error::Conflict)?;
        let (position, slot) = seat(provider, notice).ok_or(accounts::Error::Conflict)?;
        if !host.sign_in_current(notice, &slot.binding) {
            return Err(accounts::Error::Conflict);
        }
        let index = self
            .providers
            .iter()
            .position(|p| p.id == provider.id)
            .ok_or(accounts::Error::Conflict)?;
        let seats = Seats::new(&provider.id, index, self.clone());
        let pin = seats.login(position);
        let lapsed = PluginLapse {
            agent: &pin.agent,
            home: &slot.key,
            id: &pin.key.id,
            user: &pin.user,
            nonce: !slot.seat.is_empty(),
            expired: notice.said == SignIn::Expired,
        };
        let mut marker = None;
        let mut busy = false;
        let result = Library::note_plugin_lapse(root, clock, lapsed, || {
            marker = Some(
                match ExclusiveMarker::try_take(root.join("plugin-auth.json.lock")) {
                    Ok(owned) => owned,
                    Err(error) => {
                        busy = error.kind() == ErrorKind::AlreadyExists;
                        return Err(accounts::Error::Conflict);
                    }
                },
            );
            if !root
                .join("plugin-auth.json")
                .metadata()
                .is_ok_and(|file| matches_version(&file, &notice.proof.version))
                || !host.sign_in_current(notice, &slot.binding)
            {
                return Err(accounts::Error::Conflict);
            }
            Ok(())
        });
        // Release the marker after the logins lock, including any Windows
        // retries required to remove our marker.
        drop(marker);
        if busy {
            host.retry_sign_in(notice, &slot.binding);
        }
        result
    }
}
