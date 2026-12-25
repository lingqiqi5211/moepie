use super::*;
use regex_lite::Regex;
use std::sync::LazyLock;

static OTHER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("embed|rerank|image|imagen|dall-e|tts|whisper|audio|realtime|transcribe|moderation|ocr|veo|sora|speech|research|guard|computer-use").unwrap()
});
static SIZE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+(?:\.\d+)?b$").unwrap());
const HARD: &str = "a hard task: designing, debugging, a change across several files, or planning";
const EASY: &str = "an easy task: a quick question, a small edit, a lookup, or running a command";
#[derive(Clone, Copy)]
struct Rated<'a> {
    e: &'a Entry,
    out: f64,
    maker: bool,
    small: bool,
    tiny: bool,
}
impl Rated<'_> {
    fn bare(&self) -> String {
        self.e
            .model
            .id
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    }
}
fn size(id: &str) -> (bool, bool) {
    let (mut small, mut tiny) = (false, false);
    for word in id.split(|c: char| !c.is_ascii_alphanumeric() && c != '.') {
        if SIZE.is_match(word) {
            let n = word[..word.len() - 1]
                .parse::<f64>()
                .unwrap_or(f64::INFINITY);
            small |= n <= 72.;
            tiny |= n <= 15.;
        }
        small |= matches!(
            word,
            "mini"
                | "nano"
                | "flash"
                | "haiku"
                | "lite"
                | "small"
                | "air"
                | "turbo"
                | "fast"
                | "instant"
                | "tiny"
                | "highspeed"
        );
        tiny |= matches!(word, "nano" | "lite" | "tiny");
    }
    (small, tiny)
}
fn cheaper<'a, 'm>(ms: &'a [Rated<'m>], best: Rated<'_>) -> Vec<&'a Rated<'m>> {
    let mut cheap: Vec<_> = ms
        .iter()
        .filter(|m| {
            m.e.id != best.e.id
                && if best.out > 0. && m.out > 0. {
                    m.out <= best.out / 4.
                } else {
                    m.small && !best.small
                }
        })
        .collect();
    cheap.sort_by(|a, b| {
        b.maker
            .cmp(&a.maker)
            .then(a.tiny.cmp(&b.tiny))
            .then(b.e.model.released.cmp(&a.e.model.released))
            .then(b.out.total_cmp(&a.out))
    });
    cheap
}
fn steady(t: &mut Template, strong: &[Rated<'_>], best: Rated<'_>) {
    let g = &mut t.group;
    let mut seen = HashSet::new();
    g.members = strong
        .iter()
        .filter(|m| seen.insert(&m.e.provider))
        .take(3)
        .map(|m| m.e.id.clone())
        .collect();
    if g.members.len() < 2 {
        g.members.clear();
        t.need = "providers".into();
        t.of.clone_from(&best.e.provider_name);
        t.why = format!(
            "it needs models from two providers: {} is the only one",
            t.of
        )
    }
}
fn suggestion(
    (kind, name, id): (&str, &str, &str),
    ms: &[Rated<'_>],
    strong: &[Rated<'_>],
    deciders: &[String],
) -> Template {
    let mut t = Template {
        kind: kind.into(),
        group: Group {
            name: name.into(),
            id: id.into(),
            routing: "order".into(),
            ..Default::default()
        },
        why: String::new(),
        of: String::new(),
        need: String::new(),
    };
    let Some(&best) = strong.first() else {
        t.need = "provider".into();
        t.why = "no model to make it of: add a provider first".into();
        return t;
    };
    let g = &mut t.group;
    if kind == "steady" {
        steady(&mut t, strong, best);
        return t;
    }
    let cheap = cheaper(ms, best);
    let Some(&low) = cheap.first() else {
        t.need = "cheap".into();
        t.of = if best.e.model.name.is_empty() {
            best.e.model.id.clone()
        } else {
            best.e.model.name.clone()
        };
        t.why = format!("no model cheap beside {} to send the easy turns to", t.of);
        return t;
    };
    let high = || Rule {
        target: best.e.id.clone(),
        ..Default::default()
    };
    let easy = || Rule {
        target: low.e.id.clone(),
        ..Default::default()
    };
    if kind == "smart" {
        g.members = vec![best.e.id.clone(), low.e.id.clone()];
        g.rules.push(Rule {
            compact: true,
            ..easy()
        });
        g.classifier = deciders.first().cloned().unwrap_or_else(|| {
            ms.iter()
                .filter(|m| m.out > 0. && m.out <= low.out && !m.e.model.reasoning && !m.tiny)
                .min_by(|a, b| a.out.total_cmp(&b.out))
                .unwrap_or(low)
                .e
                .id
                .clone()
        });
    } else {
        g.members.push(low.e.id.clone());
        let mut others = cheap.iter().filter(|m| m.e.provider != low.e.provider);
        if let Some(extra) = others
            .clone()
            .find(|m| m.bare() != low.bare())
            .or_else(|| others.next())
        {
            g.members.push(extra.e.id.clone())
        }
        g.members.push(best.e.id.clone());
        g.rules.push(Rule {
            effort: "high".into(),
            ..high()
        });
    }
    if best.e.images && !low.e.images {
        g.rules.push(Rule {
            images: true,
            ..high()
        })
    }
    if kind == "smart" {
        g.rules.push(Rule {
            intent: HARD.into(),
            ..high()
        });
        g.rules.push(Rule {
            intent: EASY.into(),
            ..easy()
        });
    }
    t
}
impl Snapshot {
    /// Prices are keyed by qualified model ID and carry output price per million and maker provenance.
    pub fn templates(
        &self,
        prices: &BTreeMap<String, (f64, bool)>,
        deciders: &[String],
    ) -> Vec<Template> {
        let ms: Vec<_> = self
            .models
            .iter()
            .filter_map(|e| {
                let id = e.model.id.to_lowercase();
                if OTHER.is_match(&id) {
                    return None;
                }
                let (out, maker) = prices.get(&e.id).copied().unwrap_or_default();
                let (small, tiny) = size(&id);
                Some(Rated {
                    e,
                    out,
                    maker,
                    small,
                    tiny,
                })
            })
            .collect();
        let mut strong: Vec<_> = ms.iter().copied().filter(|m| m.out <= 100.).collect();
        strong.sort_by(|a, b| {
            b.maker
                .cmp(&a.maker)
                .then((b.out >= 10.).cmp(&(a.out >= 10.)))
                .then(a.small.cmp(&b.small))
                .then(b.e.model.released.cmp(&a.e.model.released))
                .then(b.out.total_cmp(&a.out))
        });
        [
            ("smart", "Hard to strong, easy to cheap", "smart-split"),
            ("thrifty", "Cheap first", "cheap-first"),
            ("steady", "Never stuck", "never-stuck"),
        ]
        .into_iter()
        .map(|template| suggestion(template, &ms, &strong, deciders))
        .collect()
    }
    pub fn add_template(&self, t: Template, name: &str) -> Result<Config, Error> {
        if !t.why.is_empty() || !matches!(t.kind.as_str(), "smart" | "thrifty" | "steady") {
            return Err(Error::Invalid("unavailable template"));
        }
        let mut g = t.group;
        let name = if name.trim().is_empty() {
            &g.name
        } else {
            name.trim()
        };
        (g.name, g.id) = self.free_name(name, &g.id);
        self.save(g)
    }
}
