//! Tool arguments are JSON text. Keep the spelling of integers, exponents,
//! quoted numbers and non-integral decimals. A fraction can span many deltas.
#[derive(Default)]
pub(super) struct Fragment {
    token: Token,
    escape: Escape,
}
#[derive(Default)]
enum Token {
    #[default]
    Start,
    String,
    Escaped,
    Integer,
    Fraction(usize),
    Literal,
}
#[derive(Default, PartialEq)]
enum Escape {
    #[default]
    None,
    Slash,
    Cr,
    CrSlash,
}
impl Fragment {
    fn number(&mut self, c: char, out: &mut String) {
        use Token::*;
        let next = match self.token {
            String if c == '\\' => Escaped,
            String if c == '"' => Start,
            String | Escaped => String,
            Integer if c == '.' => {
                self.token = Fraction(0);
                return;
            }
            Integer if c.is_ascii_digit() => Integer,
            Integer if matches!(c, 'e' | 'E') => Literal,
            Fraction(n) if c == '0' => {
                self.token = Fraction(n + 1);
                return;
            }
            Fraction(n) if c.is_ascii_digit() || matches!(c, 'e' | 'E') => {
                out.push('.');
                out.extend(std::iter::repeat_n('0', n));
                Literal
            }
            Literal if c.is_ascii_digit() || matches!(c, 'e' | 'E' | '+' | '-' | '.') => Literal,
            _ if c == '"' => String,
            _ if c == '-' || c.is_ascii_digit() => Integer,
            _ => Start,
        };
        self.token = next;
        out.push(c);
    }
    pub(super) fn json(&mut self, s: &str, glm: bool) -> String {
        use Escape::*;
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            if glm {
                // A backslash escaped by another backslash is literal. A
                // carriage return survives only if followed by a line feed.
                match std::mem::take(&mut self.escape) {
                    CrSlash if c == 'n' => {
                        for x in "\\r\\n".chars() {
                            self.number(x, &mut out)
                        }
                        continue;
                    }
                    Cr if c == '\\' => {
                        self.escape = CrSlash;
                        continue;
                    }
                    Slash | CrSlash if c == 'r' => {
                        self.escape = Cr;
                        continue;
                    }
                    Slash | CrSlash => self.number('\\', &mut out),
                    _ if c == '\\' => {
                        self.escape = Slash;
                        continue;
                    }
                    _ => (),
                }
            }
            self.number(c, &mut out);
        }
        out
    }
    pub(super) fn raw(&mut self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            if std::mem::take(&mut self.escape) == Escape::Cr && c == '\n' {
                out.push('\r');
            }
            if c == '\r' {
                self.escape = Escape::Cr;
            } else {
                out.push(c);
            }
        }
        out
    }
    pub(super) fn finish(&mut self) -> &'static str {
        match std::mem::take(&mut self.escape) {
            Escape::Slash | Escape::CrSlash => "\\",
            _ => "",
        }
    }
    pub(super) fn whole(s: &str, glm: bool) -> String {
        let mut f = Self::default();
        let mut out = f.json(s, glm);
        out.push_str(f.finish());
        out
    }
}
