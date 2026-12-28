use super::{
    super::{Store, git, local, valid_name},
    folder_readme, github,
    package_data::*,
};
use std::{io, time::Duration};

pub struct Page {
    pub readme: String,
    pub updated: Option<jiff::Timestamp>,
}

impl Store {
    pub async fn readme(&self, spec: &str) -> io::Result<Page> {
        tokio::time::timeout(Duration::from_secs(12), self.read_page(spec))
            .await
            .map_err(|_| io::ErrorKind::TimedOut)?
    }

    async fn read_page(&self, spec: &str) -> io::Result<Page> {
        if git(spec) || local(spec) {
            let dir = self.target(spec);
            if git(spec)
                && !dir.as_ref().is_ok_and(|p| p.exists())
                && let Some(repo) = repo_name(spec)
            {
                return Ok(Page {
                    readme: github::readme(&self.runtime, repo).await?,
                    updated: None,
                });
            }
            let path = dir?;
            return tokio::task::spawn_blocking(move || folder_readme(&path))
                .await
                .map_err(io::Error::other)?;
        }
        if !valid_name(spec) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let suffix = spec.replace('/', "%2F");
        let data = match npm(self, spec, &suffix, 32 << 20).await {
            Ok(doc) => doc,
            Err(error) => match dist(self, spec).await {
                Ok(Some(pkg)) if !field(&pkg, "readme").is_empty() => pkg,
                Err(reason) if error.kind() == io::ErrorKind::NotFound => return Err(reason),
                _ => return Err(error),
            },
        };
        let bytes = field(&data, "readme").as_bytes();
        Ok(Page {
            readme: String::from_utf8_lossy(&bytes[..bytes.len().min(200 << 10)]).into_owned(),
            updated: field(&data["time"], "modified").parse().ok(),
        })
    }
}
