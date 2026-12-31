//! Match the requested model, including plugin context sizes and shared pools.
use crate::{pricing::effort_family, quotas::Window};

fn same_size(a: &str, b: &str) -> bool {
    fn bare(id: &str) -> Option<&str> {
        id.rsplit_once('@')
            .map(|(name, _)| name)
            .filter(|s| !s.is_empty())
    }
    a == b || bare(a) == Some(b) || bare(b) == Some(a)
}

fn family(id: &str) -> &str {
    effort_family(id).unwrap_or(id)
}

fn generic(name: &str) -> bool {
    !name.bytes().any(|c| c.is_ascii_digit())
}

fn by_family(name: &str, model: &str) -> bool {
    name.to_lowercase().split([' ', '&']).any(|p| {
        p.len() >= 3
            && model
                .strip_prefix(p)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(['-', '_', '.']))
    })
}

fn member<'a>(ws: &'a [Window], pool: &'a Window) -> impl Iterator<Item = &'a str> {
    let given = |w: &Window| !w.family.is_empty() && !w.model.is_empty() && w.pool == pool.pool;
    let fallback = generic(&pool.pool) && pool.models.is_empty() && !ws.iter().any(given);
    pool.models.iter().map(String::as_str).chain(
        ws.iter()
            .filter(move |w| {
                if w.family.is_empty() || w.model.is_empty() {
                    return false;
                }
                w.pool == pool.pool
                    || fallback
                        && w.pool.is_empty()
                        && by_family(&pool.pool, &w.family.to_lowercase())
            })
            .map(|w| w.model.as_str()),
    )
}

pub(super) fn known(ws: &[Window], w: &Window) -> bool {
    w.pool.is_empty() || w.model.is_empty() && member(ws, w).next().is_some()
}

pub(super) fn counts(ws: &[Window], w: &Window, model: &str) -> bool {
    let model = model.trim().to_lowercase();
    if w.pool.is_empty() {
        let matches = |s: &String| same_size(&s.to_lowercase(), &model);
        if !w.models.is_empty() {
            return w.models.iter().any(matches);
        }
        if !w.not_models.is_empty() {
            return !w.not_models.iter().any(matches);
        }
        return model.contains(&w.model.to_lowercase());
    }
    let listed =
        |pool: &Window| member(ws, pool).any(|id| family(&id.to_lowercase()) == family(&model));
    !model.is_empty()
        && (listed(w)
            || generic(&w.pool)
                && by_family(&w.pool, &model)
                && !ws.iter().any(|other| {
                    !other.pool.is_empty()
                        && other.pool != w.pool
                        && other.family.is_empty()
                        && listed(other)
                }))
}
