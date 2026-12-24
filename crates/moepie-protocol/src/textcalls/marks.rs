//! Recognize the opening edge of a written call. A network record can end
//! inside a tag. Only the undecided suffix belongs to the following record.
const OPEN: [&str; 4] = [
    "<tool_call>",
    "<invoke name=",
    "<function_calls>",
    "<minimax:tool_call>",
];
const CLOSE: [&str; 5] = [
    "</tool_call>",
    "</parameter>",
    "</invoke>",
    "</function_calls>",
    "</minimax:tool_call>",
];

pub(super) fn pipe(c: char) -> bool {
    matches!(c, '|' | '｜')
}

fn pipes(s: &str) -> &str {
    s.trim_start_matches(|c: char| pipe(c) || c.is_ascii_whitespace())
}

fn body(s: &str) -> &str {
    let s = s[1..].trim_ascii_start();
    s.strip_prefix('/').unwrap_or(s).trim_ascii_start()
}

// The pipes on either side need not agree in width or count.
pub(super) fn possible(s: &str) -> bool {
    if OPEN.iter().any(|m| s.starts_with(m) || m.starts_with(s)) {
        return true;
    }
    let b = body(s);
    if b.is_empty() {
        return true;
    }
    if !b.starts_with(pipe) {
        return false;
    }
    let rest = pipes(b);
    rest.starts_with("DSML") || "DSML".starts_with(rest)
}

pub(super) fn bare_opener(s: &str) -> bool {
    matches!(
        s.trim_end(),
        "<tool_call>" | "<function_calls>" | "<minimax:tool_call>"
    )
}

// A large Chat preview can end inside a JSON escape or UTF-8 pipe. Only
// inspect the start of each candidate. A long run of DSML pipes is itself
// sufficient to wait for the line. Comparisons and HTML are not.
pub(crate) fn possible_wire(bytes: &[u8]) -> bool {
    memchr::memchr2_iter(b'<', b'\\', bytes).any(|at| {
        let rest = &bytes[at..];
        if rest[0] == b'\\' {
            return rest.starts_with(br"\u003c")
                || rest.starts_with(br"\u003C")
                || br"\u003".starts_with(rest);
        }
        let head = &rest[..rest.len().min(32)];
        let head = head.split(|&b| b == b'\\').next().expect("starts with <");
        let head = match str::from_utf8(head) {
            Ok(s) => s,
            Err(e) => str::from_utf8(&head[..e.valid_up_to()]).expect("UTF-8 prefix"),
        };
        possible(head)
    })
}

pub(super) fn cut(s: &str) -> &str {
    if let Some(i) = s.rfind('<') {
        let tail = &s[i..];
        if tail.len() > 1
            && (OPEN
                .iter()
                .chain(&CLOSE)
                .any(|t| tail.len() < t.len() && t.starts_with(tail))
                || (tail.contains(pipe) && possible(tail) && !tail.contains('>')))
        {
            return &s[..i];
        }
    }
    s
}

#[derive(Default)]
enum Code {
    #[default]
    Plain,
    Inline(usize),
    Fence(u8, usize),
}

// Track Markdown containers across packet boundaries without retaining the line.
#[derive(Default)]
enum Prefix {
    #[default]
    Margin,
    Number,
    Bullet,
    Text,
}

impl Prefix {
    fn push(&mut self, c: char) {
        use Prefix::*;
        *self = match (&self, c) {
            (_, '\r' | '\n') | (Margin, '>') => Margin,
            (Margin | Bullet, ' ' | '\t') => Margin,
            (Margin, '-' | '+' | '*') | (Number, '.' | ')') => Bullet,
            (Margin | Number, '0'..='9') => Number,
            _ => Text,
        };
    }
}

#[derive(Default)]
pub(super) struct Prose {
    code: Code,
    prefix: Prefix,
    run: u8,
    length: usize,
    escape: bool,
    previous: Option<char>,
    quoted: bool,
}

impl Prose {
    fn end_run(&mut self) {
        if self.length == 0 {
            return;
        }
        let n = std::mem::take(&mut self.length);
        let margin = matches!(self.prefix, Prefix::Margin);
        match self.code {
            Code::Inline(width) if n == width && self.run == b'`' => self.code = Code::Plain,
            Code::Fence(c, width) if margin && c == self.run && n >= width => {
                self.code = Code::Plain
            }
            Code::Plain if margin && n >= 3 => self.code = Code::Fence(self.run, n),
            Code::Plain if self.run == b'`' => self.code = Code::Inline(n),
            _ => (),
        }
        self.prefix = Prefix::Text;
    }

    pub fn find(&mut self, s: &str) -> Option<usize> {
        for (i, c) in s.char_indices() {
            if matches!(c, '`' | '~') && !self.escape {
                if self.run != c as u8 {
                    self.end_run();
                }
                self.run = c as u8;
                self.length += 1;
            } else {
                self.end_run();
                self.prefix.push(c);
                if matches!(c, '\r' | '\n') && matches!(self.code, Code::Inline(_)) {
                    self.code = Code::Plain;
                }
                if c == '<' && matches!(self.code, Code::Plain) && !self.escape && possible(&s[i..])
                {
                    return Some(i);
                }
            }
            self.escape = matches!(self.code, Code::Plain) && c == '\\' && !self.escape;
            self.quoted = match c {
                '\'' | '"' => self
                    .previous
                    .is_none_or(|p| p.is_whitespace() || "([{（【".contains(p)),
                '“' | '‘' | '「' | '『' | '«' => true,
                _ => false,
            };
            self.previous = Some(c);
        }
        None
    }

    pub fn quoted(&self) -> bool {
        self.quoted
    }
}

pub(super) struct Tag<'a> {
    pub kind: &'a str,
    pub name: Option<&'a str>,
    pub literal: bool,
    pub close: bool,
    pub after: &'a str,
}

impl Tag<'_> {
    pub fn wrapper(&self) -> bool {
        matches!(
            self.kind,
            "calls" | "function_calls" | "tool_calls" | "tool_call" | "invoke" | "parameter"
        )
    }
}

pub(super) fn attribute<'a>(input: &'a str, key: &str) -> Option<(&'a str, &'a str)> {
    let rest = input
        .trim_ascii_start()
        .strip_prefix(key)?
        .trim_ascii_start()
        .strip_prefix('=')?
        .trim_ascii_start()
        .strip_prefix('"')?;
    rest.split_once('"')
}

pub(super) fn tag(s: &str) -> Option<Tag<'_>> {
    let tail = s.strip_prefix('<')?;
    let end = tail.find(['<', '>'])?;
    let (open, rest) = tail.split_at(end);
    let after = rest.strip_prefix('>')?;
    let close = open.trim_ascii_start().starts_with('/');
    let mut b = body(&s[..s.len() - after.len() - 1]);
    let dsml = b.starts_with(pipe);
    if dsml {
        b = pipes(pipes(b).strip_prefix("DSML")?);
    } else if let Some((ns, rest)) = b.split_once(':')
        && !ns.is_empty()
        && ns
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        b = rest;
    }
    let n = b
        .find(|c: char| c.is_ascii_whitespace() || c == '=')
        .unwrap_or(b.len());
    let (kind, attrs) = b.split_at(n);
    let (name, opts) = if kind == "parameter" && attrs.starts_with('=') {
        (Some(attrs[1..].trim_ascii()), "")
    } else if let Some((v, rest)) = attribute(attrs, "name") {
        (Some(v), rest)
    } else {
        (None, attrs)
    };
    let literal = opts.match_indices("string").any(|(i, _)| {
        (i == 0 || opts.as_bytes()[i - 1].is_ascii_whitespace())
            && attribute(&opts[i..], "string").is_some_and(|(v, _)| v == "true")
    });
    if kind == "invoke" && !opts.trim_ascii().is_empty() {
        return None;
    }
    Some(Tag {
        kind,
        name,
        literal,
        close,
        after,
    })
}
