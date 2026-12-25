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
    let decoded = anagama_interp::js_json_text(s);
    let mut p = P {
        b: decoded.as_bytes(),
        i: 0,
        depth: 0,
    };
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() {
        return Err("trailing characters in JSON".into());
    }
    Ok(v)
}

const MAX_JSON_DEPTH: usize = 512;

struct P<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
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
                if self.depth >= MAX_JSON_DEPTH {
                    return Err("JSON nesting too deep".into());
                }
                self.depth += 1;
                self.i += 1;
                let mut m = BTreeMap::new();
                if self.peek()? == b'}' {
                    self.i += 1;
                    self.depth -= 1;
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
                self.depth -= 1;
                Ok(Json::Obj(m))
            }
            b'[' => {
                if self.depth >= MAX_JSON_DEPTH {
                    return Err("JSON nesting too deep".into());
                }
                self.depth += 1;
                self.i += 1;
                let mut a = Vec::new();
                if self.peek()? == b']' {
                    self.i += 1;
                    self.depth -= 1;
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
                self.depth -= 1;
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
                if !anagama_interp::is_json_number(txt) {
                    return Err(format!("invalid JSON number: {txt}"));
                }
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
            && !rest[..end].iter().any(|&b| b < 0x20)
        {
            let s = std::str::from_utf8(&rest[..end]).map_err(|_| "bad utf8".to_string())?;
            self.i += end + 1;
            return Ok(s.to_string());
        }
        let mut units: Vec<u16> = Vec::new();
        loop {
            let c = *self
                .b
                .get(self.i)
                .ok_or_else(|| "unterminated JSON string".to_string())?;
            if c < 0x20 {
                return Err("control character in JSON string".into());
            }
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
                        b'n' => units.push('\n' as u16),
                        b't' => units.push('\t' as u16),
                        b'r' => units.push('\r' as u16),
                        b'"' => units.push('"' as u16),
                        b'\\' => units.push('\\' as u16),
                        b'/' => units.push('/' as u16),
                        b'b' => units.push(0x08),
                        b'f' => units.push(0x0C),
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
                            units.push(cp as u16);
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
                    let txt = std::str::from_utf8(&self.b[start..end]).map_err(|_| "bad utf8")?;
                    let mut buf = [0u16; 2];
                    for ch in txt.chars() {
                        units.extend_from_slice(ch.encode_utf16(&mut buf));
                    }
                    self.i = end;
                }
            }
        }
        Ok(anagama_interp::js_from_units(&units))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FuzzRng(u64);

    impl FuzzRng {
        fn new(seed: u64) -> Self {
            Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
        }
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn below(&mut self, n: u32) -> u32 {
            (self.next() % u64::from(n)) as u32
        }
    }

    #[test]
    fn rejects_control_chars_and_lax_numbers() {
        for bad in [
            "\"a\u{1}b\"",
            "+1",
            "01",
            "1.",
            ".5",
            "1e",
            "-",
            "[1,]",
            "{\"a\":1,}",
            "\"\\u12\"",
            "nul",
        ] {
            assert!(parse_json(bad).is_err(), "lir parser accepted {bad:?}");
            assert!(
                anagama_interp::parse_json(bad).is_err(),
                "interp parser accepted {bad:?}"
            );
        }
        for good in [
            "0",
            "-0",
            "1.5e-3",
            "\"ok\"",
            "[1,2,{\"a\":true}]",
            " { \"a\" : null } ",
            "\"\\ud83d\\udca5\"",
        ] {
            assert!(parse_json(good).is_ok(), "lir parser rejected {good:?}");
            assert!(
                anagama_interp::parse_json(good).is_ok(),
                "interp parser rejected {good:?}"
            );
        }
    }

    #[test]
    fn deep_nesting_is_an_err_not_a_stack_overflow() {
        let deep_arr = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        let deep_obj = format!("{}1{}", "{\"a\":".repeat(2_000), "}".repeat(2_000));
        for deep in [deep_arr, deep_obj] {
            assert!(parse_json(&deep).is_err());
            assert!(anagama_interp::parse_json(&deep).is_err());
        }
        let ok = format!("{}{}", "[".repeat(64), "]".repeat(64));
        assert!(parse_json(&ok).is_ok());
        assert!(anagama_interp::parse_json(&ok).is_ok());
    }

    #[test]
    fn parity_with_tir_json_parser_on_mutated_inputs() {
        const SEEDS: &[&str] = &[
            "{\"a\":1,\"b\":[true,false,null],\"c\":\"x\\n\"}",
            "[1.5e-3,-0,\"💥\",{\"k\":[]}]",
            "\"\\ud83d\\udca5\"",
        ];
        const ALPHABET: &[u8] = b"{}[],:\"\\/0123456789.eE+-truefalsnul \t\x01uxABCabc";
        const CHUNKS: &[&str] = &[
            "{", "}", "[", "]", ",", ":", "\"", "\\", "/", "0", "1", ".", "e", "-", "+", "t", "f",
            "n", "u", " ", "true", "false", "null", "\\u0041", "\u{1}", "é",
        ];
        for seed in 0..3000u64 {
            let mut rng = FuzzRng::new(seed);
            let start = if seed % 3 == 0 {
                ""
            } else {
                SEEDS[(seed as usize) % SEEDS.len()]
            };
            let mut chars: Vec<char> = start.chars().collect();
            let edits = 1 + rng.below(4);
            for _ in 0..edits {
                match rng.below(3) {
                    0 => {
                        let at = rng.below(chars.len() as u32 + 1) as usize;
                        let ch = char::from(ALPHABET[rng.below(ALPHABET.len() as u32) as usize]);
                        chars.insert(at, ch);
                    }
                    1 if !chars.is_empty() => {
                        let at = rng.below(chars.len() as u32) as usize;
                        chars.remove(at);
                    }
                    _ => {
                        let at = rng.below(chars.len() as u32 + 1) as usize;
                        let chunk = CHUNKS[rng.below(CHUNKS.len() as u32) as usize];
                        for (k, c) in chunk.chars().enumerate() {
                            chars.insert(at + k, c);
                        }
                    }
                }
            }
            let s: String = chars.into_iter().collect();
            let lir = parse_json(&s);
            let tir = anagama_interp::parse_json(&s);
            assert_eq!(
                lir.is_ok(),
                tir.is_ok(),
                "parser acceptance diverged on seed {seed} input {s:?}: lir={lir:?} tir={tir:?}"
            );
        }
    }
}
