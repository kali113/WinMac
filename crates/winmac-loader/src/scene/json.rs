// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
// SPDX-License-Identifier: GPL-3.0-or-later
//! A small, strict JSON reader for scene files: a scene comes from the internet, so everything it may hold is bounded.

#[derive(Debug, PartialEq)]
pub enum Value {
    Null,
    Bool,
    Number(f64),
    Text(String),
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Object(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn number(&self) -> Option<f64> {
        if let Self::Number(n) = self { Some(*n) } else { None }
    }
    pub fn text(&self) -> Option<&str> {
        if let Self::Text(s) = self { Some(s) } else { None }
    }
    pub fn list(&self) -> Option<&[Value]> {
        if let Self::List(l) = self { Some(l) } else { None }
    }
}

const MAX_DEPTH: u32 = 8;

pub fn parse(text: &str) -> Result<Value, String> {
    let mut p = Parser { text, at: 0 };
    let value = p.value(0)?;
    p.space();
    if p.at < text.len() { Err(p.wrong("text after the end")) } else { Ok(value) }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn wrong(&self, what: &str) -> String {
        format!("not valid JSON at byte {}: {what}", self.at)
    }
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }
    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }
    fn take(&mut self, c: u8) -> bool {
        self.space();
        let found = self.peek() == Some(c);
        self.at += usize::from(found);
        found
    }
    fn expect(&mut self, c: u8) -> Result<(), String> {
        if self.take(c) { Ok(()) } else { Err(self.wrong(&format!("expected {}", c as char))) }
    }

    fn value(&mut self, depth: u32) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err(self.wrong("too many levels"));
        }
        self.space();
        match self.peek() {
            None => Err(self.wrong("the text ends")),
            Some(b'{') => {
                self.at += 1;
                let mut items: Vec<(String, Value)> = Vec::new();
                if self.take(b'}') {
                    return Ok(Value::Object(items));
                }
                loop {
                    self.space();
                    let key = self.string()?;
                    if items.iter().any(|(k, _)| *k == key) {
                        return Err(self.wrong("the same name twice"));
                    }
                    self.expect(b':')?;
                    items.push((key, self.value(depth + 1)?));
                    if !self.take(b',') {
                        break;
                    }
                }
                self.expect(b'}')?;
                Ok(Value::Object(items))
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                if self.take(b']') {
                    return Ok(Value::List(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    if !self.take(b',') {
                        break;
                    }
                }
                self.expect(b']')?;
                Ok(Value::List(items))
            }
            Some(b'"') => self.string().map(Value::Text),
            Some(b'-' | b'0'..=b'9') => {
                let from = self.at;
                while matches!(self.peek(), Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')) {
                    self.at += 1;
                }
                let number: f64 = self.text[from..self.at].parse().map_err(|_| self.wrong("a number"))?;
                if number.is_finite() { Ok(Value::Number(number)) } else { Err(self.wrong("a number too large")) }
            }
            _ => {
                for (word, value) in [("true", Value::Bool), ("false", Value::Bool), ("null", Value::Null)] {
                    if self.text[self.at..].starts_with(word) {
                        self.at += word.len();
                        return Ok(value);
                    }
                }
                Err(self.wrong("an unknown word"))
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        let mut chars = self.text[self.at..].char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => {
                    self.at += i + 1;
                    return Ok(out);
                }
                '\\' => match chars.next() {
                    Some((_, c @ ('"' | '\\' | '/'))) => out.push(c),
                    Some((_, 'n')) => out.push('\n'),
                    Some((_, 't')) => out.push('\t'),
                    Some((_, 'u')) => {
                        let hex: String = chars.by_ref().take(4).map(|(_, c)| c).collect();
                        let code = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
                        out.push(code.ok_or_else(|| self.wrong("an unknown escape"))?);
                    }
                    _ => return Err(self.wrong("an unknown escape")),
                },
                c if (c as u32) < 0x20 => return Err(self.wrong("a control character in a text")),
                c => out.push(c),
            }
        }
        Err(self.wrong("a text without an end"))
    }
}

#[test]
fn reads_what_json_allows_and_nothing_else() {
    let v = parse(" {\"a\": [1, -2.5e1, \"x\\u00d7\\n\"], \"b\": null, \"c\": {}, \"d\": true} ").unwrap();
    let a = v.get("a").unwrap().list().unwrap();
    assert_eq!((a[0].number(), a[1].number(), a[2].text()), (Some(1.), Some(-25.), Some("x×\n")));
    assert_eq!((v.get("b"), v.get("d")), (Some(&Value::Null), Some(&Value::Bool)));
    for bad in ["", "{", "[1,]", "{\"a\" 1}", "{\"a\":1,\"a\":2}", "1 2", "1e999", "nan", "\"\u{1}\"", "\"\\x\"", "--1", "\"a", "\"\\ud800\""] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    assert!(parse(&"[".repeat(100_000)).unwrap_err().contains("levels"));
}
