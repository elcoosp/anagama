//! Minimal JSON parser shared by LIR reference interp and Cranelift host fns.

use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub enum Json {
    Num(f64),
    Bool(bool),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
    Void,
}

pub fn parse_json(s: &str) -> Result<Json, String> {
    let mut p = P {
        b: s.as_bytes(),
        i: 0,
    };
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() {
        return Err("trailing characters in JSON".into());
    }
    Ok(v)
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Result<u8, String> {
        self.ws();
        self.b
            .get(self.i)
            .copied()
            .ok_or_else(|| "unexpected end of JSON".to_string())
    }
    fn value(&mut self) -> Result<Json, String> {
        match self.peek()? {
            b'{' => {
                self.i += 1;
                let mut m = BTreeMap::new();
                if self.peek()? == b'}' {
                    self.i += 1;
                    return Ok(Json::Obj(m));
                }
                loop {
                    let k = match self.value()? {
                        Json::Str(s) => s,
                        _ => return Err("JSON object key must be string".into()),
                    };
                    if self.peek()? != b':' {
                        return Err("expected : in JSON object".into());
                    }
                    self.i += 1;
                    let v = self.value()?;
                    m.insert(k, v);
                    match self.peek()? {
                        b',' => self.i += 1,
                        b'}' => {
                            self.i += 1;
                            break;
                        }
                        _ => return Err("expected , or } in JSON object".into()),
                    }
                }
                Ok(Json::Obj(m))
            }
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                if self.peek()? == b']' {
                    self.i += 1;
                    return Ok(Json::Arr(a));
                }
                loop {
                    a.push(self.value()?);
                    match self.peek()? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            break;
                        }
                        _ => return Err("expected , or ] in JSON array".into()),
                    }
                }
                Ok(Json::Arr(a))
            }
            b'"' => Ok(Json::Str(self.string()?)),
            b't' => self.lit("true", Json::Bool(true)),
            b'f' => self.lit("false", Json::Bool(false)),
            b'n' => self.lit("null", Json::Void),
            _ => {
                let start = self.i;
                while self.i < self.b.len()
                    && matches!(
                        self.b[self.i],
                        b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                    )
                {
                    self.i += 1;
                }
                let txt = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| "bad utf8")?;
                txt.parse::<f64>()
                    .map(Json::Num)
                    .map_err(|e| format!("bad JSON number: {e}"))
            }
        }
    }
    fn lit(&mut self, word: &str, v: Json) -> Result<Json, String> {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Ok(v)
        } else {
            Err(format!("expected {word}"))
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        // Fast path (memchr): simple strings without escapes.
        let rest = &self.b[self.i..];
        if let Some(end) = memchr::memchr2(b'"', b'\\', rest)
            && rest[end] == b'"'
        {
            let s = std::str::from_utf8(&rest[..end]).map_err(|_| "bad utf8".to_string())?;
            self.i += end + 1;
            return Ok(s.to_string());
        }
        let mut out = String::new();
        loop {
            let c = *self
                .b
                .get(self.i)
                .ok_or_else(|| "unterminated JSON string".to_string())?;
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = *self
                        .b
                        .get(self.i)
                        .ok_or_else(|| "unterminated escape".to_string())?;
                    self.i += 1;
                    match e {
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        b'r' => out.push('\r'),
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'u' => {
                            let hex = self
                                .b
                                .get(self.i..self.i + 4)
                                .ok_or_else(|| "bad escape".to_string())?;
                            let cp = u32::from_str_radix(
                                std::str::from_utf8(hex).map_err(|_| "bad utf8")?,
                                16,
                            )
                            .map_err(|_| "bad \\u")?;
                            self.i += 4;
                            // A high surrogate followed by an escaped low
                            // surrogate is one supplementary code point.
                            if (0xD800..=0xDBFF).contains(&cp)
                                && self.b.get(self.i) == Some(&b'\\')
                                && self.b.get(self.i + 1) == Some(&b'u')
                            {
                                if let Some(hex2) = self.b.get(self.i + 2..self.i + 6) {
                                    let cp2 = u32::from_str_radix(
                                        std::str::from_utf8(hex2).map_err(|_| "bad utf8")?,
                                        16,
                                    )
                                    .map_err(|_| "bad \\u")?;
                                    if (0xDC00..=0xDFFF).contains(&cp2) {
                                        self.i += 6;
                                        let c = 0x10000 + ((cp - 0xD800) << 10) + (cp2 - 0xDC00);
                                        out.push(char::from_u32(c).unwrap_or('\u{fffd}'));
                                        continue;
                                    }
                                }
                            }
                            // Lone surrogates are unrepresentable in the
                            // UTF-8-backed value type (recorded).
                            out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                        }
                        _ => return Err("bad JSON escape".into()),
                    }
                }
                _ => {
                    let start = self.i - 1;
                    let len = if c < 0x80 {
                        1
                    } else if c >= 0xF0 {
                        4
                    } else if c >= 0xE0 {
                        3
                    } else {
                        2
                    };
                    let end = (start + len).min(self.b.len());
                    out.push_str(std::str::from_utf8(&self.b[start..end]).map_err(|_| "bad utf8")?);
                    self.i = end;
                }
            }
        }
        Ok(out)
    }
}
