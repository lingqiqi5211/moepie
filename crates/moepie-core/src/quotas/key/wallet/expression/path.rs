use serde_json::Value;

const MAX_ITEMS: usize = 8192;

pub(super) fn token(input: &str) -> Option<&str> {
    let mut pos = 0;
    while let Some(b) = input.as_bytes().get(pos) {
        match *b {
            b'[' => pos += input[pos..].find(']')? + 1,
            b'*' if pos == 0 || input.as_bytes()[pos - 1] == b'.' => pos += 1,
            b'+' | b'-' | b'*' | b'/' | b'(' | b')' | b' ' | b'\t' => break,
            _ => pos += 1,
        }
    }
    (pos > 0).then(|| &input[..pos])
}

pub(super) fn read<'a>(mut path: &str, body: &'a Value) -> Option<(Vec<&'a Value>, bool)> {
    if path.is_empty() || token(path)? != path {
        return None;
    }
    let mut rows = vec![body];
    let mut spread = false;
    loop {
        let end = segment_end(path)?;
        let segment = Segment::parse(&path[..end])?;
        spread |= segment.key == "*" || !segment.tests.is_empty();
        let mut next = Vec::new();
        for value in rows {
            segment.append(value, &mut next);
            if next.len() > MAX_ITEMS {
                return None;
            }
        }
        rows = next;
        if end == path.len() {
            break;
        }
        path = &path[end + 1..];
    }
    Some((rows, spread))
}

fn segment_end(path: &str) -> Option<usize> {
    let mut i = 0;
    while let Some(b) = path.as_bytes().get(i) {
        match *b {
            b'.' => break,
            b'[' => i += path[i..].find(']')? + 1,
            _ => i += 1,
        }
    }
    Some(i)
}

struct Segment<'a> {
    key: &'a str,
    tests: Vec<Test<'a>>,
}
struct Test<'a> {
    field: &'a str,
    value: &'a str,
    not: bool,
}

impl<'a> Segment<'a> {
    fn parse(raw: &'a str) -> Option<Self> {
        if raw.is_empty() {
            return None;
        }
        let split = raw.find('[').unwrap_or(raw.len());
        let key = &raw[..split];
        let mut rest = &raw[split..];
        let mut tests = Vec::new();
        while !rest.is_empty() {
            let (raw, after) = rest.strip_prefix('[')?.split_once(']')?;
            let (key, want) = raw.split_once('=')?;
            let not = key.ends_with('!');
            let field = key.trim_end_matches('!').trim();
            if field.is_empty() {
                return None;
            }
            tests.push(Test {
                field,
                value: want.trim().trim_matches(['\'', '"']),
                not,
            });
            rest = after;
        }
        Some(Self { key, tests })
    }
    fn append<'b>(&self, value: &'b Value, next: &mut Vec<&'b Value>) {
        if self.key == "*" {
            match value {
                Value::Array(rows) => next.extend(rows.iter().filter(|v| self.accepts(v))),
                Value::Object(rows) => next.extend(rows.values().filter(|v| self.accepts(v))),
                _ => {}
            }
            return;
        }
        let v = if self.key.is_empty() {
            value
        } else {
            child(value, self.key)
        };
        if self.tests.is_empty() {
            next.push(v);
        } else if let Value::Array(rows) = v {
            next.extend(rows.iter().filter(|v| self.accepts(v)));
        } else if self.accepts(v) {
            next.push(v);
        }
    }
    fn accepts(&self, start: &Value) -> bool {
        self.tests.iter().all(|test| {
            let value = test.field.split('.').fold(start, child);
            let matched = match value {
                Value::String(value) => value == test.value,
                Value::Number(value) => value.to_string() == test.value,
                Value::Bool(value) => {
                    if *value {
                        test.value == "true"
                    } else {
                        test.value == "false"
                    }
                }
                _ => false,
            };
            !start.is_null() && matched != test.not
        })
    }
}

fn child<'a>(value: &'a Value, key: &str) -> &'a Value {
    if value.is_array() {
        key.parse::<usize>()
            .ok()
            .and_then(|n| value.get(n))
            .unwrap_or(&Value::Null)
    } else {
        &value[key]
    }
}
