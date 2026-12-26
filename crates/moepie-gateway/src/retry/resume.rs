//! The stream owner supplies what reached the client. Framing and usage stay in hold.
use moepie_protocol::{Protocol, ir::Event, quirks::Rules};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Cut<'a> {
    pub text: &'a str,
    pub thinking: &'a str,
    pub tool_started: bool,
    pub cancelled: bool,
    pub status: u16,
    pub code: &'a str,
    pub retries: u8,
    pub refused: bool,
}

pub struct Resume {
    pub body: Vec<u8>,
    pub echo: Echo,
}

/// Start with the original request every time, including on the second cut.
pub fn plan(rules: Rules<'_>, wire: Protocol, original: &[u8], cut: Cut<'_>) -> Option<Resume> {
    if cut.tool_started
        || cut.cancelled
        || cut.refused
        || cut.retries >= 2
        || !cut.code.is_empty()
        || matches!(cut.status, 400 | 404 | 422)
        || cut.text.is_empty() && cut.thinking.is_empty()
    {
        return None;
    }
    let text = cut.text.trim_end();
    let old: Value = serde_json::from_slice(original).ok()?;
    let mut body = old.clone();
    let turns = body.get_mut("messages")?.as_array_mut()?;
    let body = match wire {
        Protocol::Chat => {
            let mode = rules.prefill()?;
            let mut turn = json!({"role":"assistant", "content":text, (mode):true});
            if !cut.thinking.is_empty() {
                turn["reasoning_content"] = cut.thinking.into();
            }
            turns.push(turn);
            super::learned::encode(original, &old, &body)?
        }
        // Messages cannot replay unsigned thinking. Ask anew if that was all.
        Protocol::Messages if text.is_empty() => original.to_vec(),
        Protocol::Messages => {
            turns.push(json!({"role":"assistant","content":[{"type":"text","text":text}]}));
            super::learned::encode(original, &old, &body)?
        }
        _ => return None,
    };
    Some(Resume {
        body,
        echo: Echo {
            prefix: text.into(),
            matched: 0,
        },
    })
}

pub struct Echo {
    prefix: String,
    matched: usize,
}

impl Echo {
    /// Hold a possible prefix across events, release it in full on a mismatch.
    /// Compare each byte only once even when the vendor sends single characters.
    pub fn text(&mut self, chunk: &str) -> String {
        let rest = &self.prefix[self.matched..];
        if rest.len() > chunk.len() && rest.starts_with(chunk) {
            self.matched += chunk.len();
            return String::new();
        }
        let out = match chunk.strip_prefix(rest) {
            Some(s) => s.to_owned(),
            None => [&self.prefix[..self.matched], chunk].concat(),
        };
        self.prefix.clear();
        self.matched = 0;
        out
    }

    pub fn filter(&mut self, event: Event) -> Option<Event> {
        match event {
            Event::ThinkingStart
            | Event::Thinking(_)
            | Event::Signature(_)
            | Event::Redacted(_) => None,
            Event::Text(s) => Some(self.text(&s))
                .filter(|s| !s.is_empty())
                .map(Event::Text),
            other => Some(other),
        }
    }
}
