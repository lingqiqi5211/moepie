//! Lexical paths only. The caller supplies the home used to expand a tilde.
fn drive(p: &str) -> bool {
    p.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && p.get(1..).is_some_and(|s| s == ":" || s.starts_with(":/"))
}
fn key(path: &str, home: &str) -> Option<String> {
    let mut p = path.trim().replace('\\', "/");
    if p == "~" || p.starts_with("~/") {
        if home.is_empty() {
            return None;
        }
        p = home.replace('\\', "/") + &p[1..];
    }
    if let Some(share) = p.strip_prefix("//")
        && let Some((host, linux)) = share.split_once('/')
        && (host.eq_ignore_ascii_case("wsl$") || host.eq_ignore_ascii_case("wsl.localhost"))
        && !linux.starts_with('/')
        && !linux.is_empty()
    {
        p = format!("/{}", linux.split_once('/').map_or("", |(_, path)| path));
    }
    if drive(&p) {
        p = format!("/mnt/{}{}", &p[..1], &p[2..]);
    }
    if !p.starts_with('/') {
        return None;
    }
    let fold = cfg!(any(windows, target_os = "macos"))
        || p.strip_prefix("/mnt/").is_some_and(|s| {
            s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && (s.len() == 1 || s.as_bytes()[1] == b'/')
        });
    let mut parts = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let s = format!("/{}", parts.join("/"));
    Some(if fold { s.to_lowercase() } else { s })
}
pub(super) fn under(path: &str, root: &str, home: &str) -> bool {
    let (Some(f), Some(r)) = (key(path, home), key(root, home)) else {
        return false;
    };
    r == "/" || f == r || f.strip_prefix(&r).is_some_and(|s| s.starts_with('/'))
}
pub(super) fn clean(paths: &mut Vec<String>) -> Result<(), &'static str> {
    let mut result = Vec::new();
    for p in paths.iter() {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let t = p.trim_end_matches(['/', '\\']);
        let p = if t.is_empty() || t.len() == 2 && t.ends_with(':') {
            p
        } else {
            t
        };
        if !(p.starts_with('/')
            || p.starts_with("\\\\")
            || p == "~"
            || p.starts_with("~/")
            || p.starts_with("~\\")
            || drive(&p.replace('\\', "/")))
        {
            return Err("expected an absolute folder");
        }
        if !result.iter().any(|v| v == p) {
            result.push(p.to_owned());
        }
    }
    *paths = result;
    Ok(())
}
