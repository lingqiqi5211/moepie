use super::{Decision, Fact, Parsed, Route, Sent, remove};
use moepie_core::outage::{token_floor, with_token_floor};
use moepie_protocol::{
    Protocol,
    quirks::{Options, Rules},
};
use serde_json::Value;

/// Use the existing protocol capper on the limit and its dependent budget only.
/// Reapplying all the vendor transformations here could undo a previous retry.
pub(super) fn cap(v: &mut Value, wire: Protocol, n: u64, fill: bool) {
    let keys: &[&str] = match wire {
        Protocol::Chat => &["max_tokens", "max_completion_tokens"],
        Protocol::Responses => &["max_output_tokens"],
        Protocol::Messages => &["max_tokens", "thinking"],
        Protocol::Gemini => &["generationConfig"],
    };
    if wire == Protocol::Gemini
        && fill
        && v["generationConfig"]["maxOutputTokens"].is_null()
        && (v.get("generationConfig").is_none() || v["generationConfig"].is_object())
    {
        v["generationConfig"]["maxOutputTokens"] = n.into();
        return;
    }
    let mut limits = serde_json::Map::new();
    for &k in keys {
        if let Some(value) = v.get(k) {
            limits.insert(k.into(), value.clone());
        }
    }
    let options = Options {
        output: Some(n),
        translated: fill && wire != Protocol::Messages,
        ..Options::default()
    };
    let b = Rules::new("", "", "").body(wire, serde_json::to_vec(&limits).unwrap(), options);
    if let Ok(result) = serde_json::from_slice::<Value>(&b) {
        for &k in keys {
            if let Some(value) = result.get(k) {
                v[k] = value.clone();
            }
        }
    }
}
fn output(v: &Value, wire: Protocol) -> u64 {
    let n = |s: &str| v[s].as_u64().unwrap_or_default();
    match wire {
        Protocol::Chat => n("max_tokens").max(n("max_completion_tokens")),
        Protocol::Messages => n("max_tokens"),
        Protocol::Responses => n("max_output_tokens"),
        Protocol::Gemini => v["generationConfig"]["maxOutputTokens"]
            .as_u64()
            .unwrap_or_default(),
    }
}
fn digits(s: &str) -> Option<u64> {
    s.trim_start()
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}
fn reply_left(s: &str) -> Option<u64> {
    let (window, prompt) = if let Some((_, tail)) = s.split_once("maximum context length is ") {
        let (w, t) = tail.split_once(" tokens")?;
        let t = &t[..t.floor_char_boundary(260.min(t.len()))];
        let p = if let Some((a, b)) = t.split_once(" in the messages, ") {
            if !b.contains(" in the completion)") {
                return None;
            }
            a.rsplit_once('(')?.1.parse().ok()?
        } else {
            digits(
                t.split_once("your prompt contains at least ")?
                    .1
                    .split_once(" input tokens")?
                    .0,
            )?
        };
        (w.parse::<u64>().ok()?, p)
    } else {
        let (_, tail) = s.split_once("input length and ")?;
        let (field, math) = tail.split_once(" exceed context limit:")?;
        if !field.contains("max_tokens") {
            return None;
        }
        let (p, rest) = math.split_once('+')?;
        (digits(rest.split_once('>')?.1)?, p.trim().parse().ok()?)
    };
    (prompt > 0 && prompt < window).then(|| window - prompt)
}
const LIMIT_WORDS: &[&str] = &[
    "max_output_tokens",
    "max_completion_tokens",
    "max_tokens",
    "maxoutputtokens",
    "max output tokens",
    "max completion tokens",
    "max tokens",
];
fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}
fn mentions(s: &str) -> impl Iterator<Item = usize> + '_ {
    LIMIT_WORDS.iter().flat_map(move |k| {
        s.match_indices(*k).filter_map(move |(at, w)| {
            let end = at + w.len();
            (!s[..at].ends_with(word) && !s[end..].starts_with(word)).then_some(end)
        })
    })
}
fn limit_field(target: &str) -> bool {
    LIMIT_WORDS.contains(&target) || target == "generationconfig.maxoutputtokens"
}
fn stated(s: &str, asked: u64, err: &Parsed) -> Option<u64> {
    fn least(t: &str, asked: u64) -> Option<u64> {
        let mut previous: Option<usize> = None;
        let mut end = 0;
        t.split(|c: char| !c.is_ascii_digit())
            .filter_map(|n| {
                let prefix = &t[..end.min(t.len())];
                let after = end + n.len();
                let suffix = &t[after..];
                end = after + suffix.chars().next().map_or(0, char::len_utf8);
                if !(3..=9).contains(&n.len()) {
                    return None;
                }
                let label = prefix.trim_end_matches(|c: char| !c.is_alphanumeric());
                // A bare code can follow a cap as in “8192 (2013)”. The
                // requested amount in “200000 (8192)” is not itself a cap.
                let trailing_code = previous.is_some_and(|at| {
                    prefix[at..].trim_start_matches(')').trim() == "("
                        && suffix.trim_start().starts_with(')')
                });
                if trailing_code
                    || [
                        "error",
                        "code",
                        "status",
                        "http",
                        "request id",
                        "request_id",
                        "错误码",
                    ]
                    .iter()
                    .any(|w| {
                        label
                            .strip_suffix(*w)
                            .is_some_and(|before| !before.ends_with(word))
                    })
                {
                    return None;
                }
                let cap = n.parse::<u64>().ok().filter(|n| *n >= 512 && *n < asked)?;
                previous = Some(after);
                Some(cap)
            })
            .min()
    }
    mentions(s)
        .filter_map(|end| {
            least(
                &s[end..s.floor_char_boundary((end + 120).min(s.len()))],
                asked,
            )
            .or_else(|| {
                least(
                    &s[s.ceil_char_boundary(end.saturating_sub(120))..end],
                    asked,
                )
            })
        })
        .chain(
            err.issues
                .iter()
                .filter(|i| limit_field(&i.target()))
                .filter_map(|i| {
                    let t = i.text.to_ascii_lowercase();
                    least(&t[..t.floor_char_boundary(120.min(t.len()))], asked)
                }),
        )
        .min()
}

pub(super) fn fit_output(
    r: Route<'_>,
    request: Sent<'_>,
    err: &Parsed,
    v: &mut Value,
    d: &mut Decision,
) -> bool {
    if request.count_tokens {
        return false;
    }
    let s = err.text.to_ascii_lowercase();
    if let Some(n) = reply_left(&s) {
        if d.next.room || n < 8192 {
            return false;
        }
        d.next.room = true;
        d.replay.once = Some(super::Once::Room(n));
        cap(v, r.wire, n, true);
        return true;
    }
    if let Some(n) = token_floor(&s) {
        if !d.next.floor && err.status == 400 {
            d.body = with_token_floor(request.body, n);
            d.next.floor = d.body.is_some();
            d.replay.once = Some(super::Once::Floor(n));
        }
        return true;
    }
    if mentions(&s).next().is_none() && !err.issues.iter().any(|i| limit_field(&i.target())) {
        return false;
    }
    if d.next.caps < 2
        && let Some(n) = stated(&s, output(v, r.wire), err)
    {
        cap(v, r.wire, n, false);
        d.next.caps += 1;
        d.now.push(Fact::Output(n));
        return true;
    }
    let filled = match (r.wire, request.filled) {
        (Protocol::Chat, Some("max_tokens")) => "max_tokens",
        (Protocol::Chat, Some("max_completion_tokens")) => "max_completion_tokens",
        (Protocol::Responses, Some("max_output_tokens")) => "max_output_tokens",
        _ => return false,
    };
    if remove(v, filled) {
        d.replay.once = Some(super::Once::Filled(filled));
        d.now.push(Fact::Filled);
        return true;
    }
    false
}
