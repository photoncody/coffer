//! Steam's two KeyValues file formats: the binary one of `shortcuts.vdf`
//! and the text one of `loginusers.vdf`.
//!
//! The binary reader keeps every value exactly as it was read, including
//! types Coffer never writes, so the shortcuts of other programs survive a
//! round trip unchanged.

use anyhow::{Result, bail};

const MAP: u8 = 0x00;
const STRING: u8 = 0x01;
const INT32: u8 = 0x02;
const FLOAT32: u8 = 0x03;
const POINTER: u8 = 0x04;
const WIDE_STRING: u8 = 0x05;
const COLOR: u8 = 0x06;
const UINT64: u8 = 0x07;
const END: u8 = 0x08;
const INT64: u8 = 0x0A;

/// A value in a binary KeyValues file. Strings are kept as bytes: Steam
/// writes UTF-8, but nothing guarantees it for entries others created.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Map(Map),
    String(Vec<u8>),
    Int32(i32),
    Float32([u8; 4]),
    Pointer([u8; 4]),
    WideString(Vec<u16>),
    Color([u8; 4]),
    UInt64(u64),
    Int64(i64),
}

/// Keys in file order. Steam's own keys differ in case between versions
/// (`AppName`, `appname`), so lookups ignore case.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Map(pub Vec<(Vec<u8>, Value)>);

impl Map {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| k.eq_ignore_ascii_case(key.as_bytes())).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.0.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key.as_bytes())).map(|(_, v)| v)
    }

    /// Replaces the value under `key` (keeping the key's existing spelling
    /// and position), or appends it.
    pub fn set(&mut self, key: &str, value: Value) {
        match self.get_mut(key) {
            Some(slot) => *slot = value,
            None => self.0.push((key.as_bytes().to_vec(), value)),
        }
    }

    pub fn str(&self, key: &str) -> Option<String> {
        match self.get(key)? {
            Value::String(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        }
    }

    pub fn int(&self, key: &str) -> Option<i32> {
        match self.get(key)? {
            Value::Int32(n) => Some(*n),
            _ => None,
        }
    }

    pub fn map(&self, key: &str) -> Option<&Map> {
        match self.get(key)? {
            Value::Map(m) => Some(m),
            _ => None,
        }
    }

    pub fn map_mut(&mut self, key: &str) -> Option<&mut Map> {
        match self.get_mut(key)? {
            Value::Map(m) => Some(m),
            _ => None,
        }
    }
}

pub fn string(s: &str) -> Value {
    Value::String(s.as_bytes().to_vec())
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8> {
        let Some(&b) = self.data.get(self.pos) else { bail!("the file ends too early") };
        self.pos += 1;
        Ok(b)
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let Some(bytes) = self.data.get(self.pos..self.pos + N) else { bail!("the file ends too early") };
        self.pos += N;
        Ok(bytes.try_into().expect("slice of length N"))
    }

    fn cstring(&mut self) -> Result<Vec<u8>> {
        let rest = &self.data[self.pos..];
        let Some(len) = rest.iter().position(|&b| b == 0) else { bail!("a string is not terminated") };
        self.pos += len + 1;
        Ok(rest[..len].to_vec())
    }

    fn wide(&mut self) -> Result<Vec<u16>> {
        let mut out = Vec::new();
        loop {
            let unit = u16::from_le_bytes(self.take()?);
            if unit == 0 {
                return Ok(out);
            }
            out.push(unit);
        }
    }

    fn map(&mut self, depth: usize) -> Result<Map> {
        if depth > 32 {
            bail!("the file is nested too deeply");
        }
        let mut map = Map::default();
        loop {
            let kind = self.byte()?;
            if kind == END {
                return Ok(map);
            }
            let key = self.cstring()?;
            let value = match kind {
                MAP => Value::Map(self.map(depth + 1)?),
                STRING => Value::String(self.cstring()?),
                INT32 => Value::Int32(i32::from_le_bytes(self.take()?)),
                FLOAT32 => Value::Float32(self.take()?),
                POINTER => Value::Pointer(self.take()?),
                WIDE_STRING => Value::WideString(self.wide()?),
                COLOR => Value::Color(self.take()?),
                UINT64 => Value::UInt64(u64::from_le_bytes(self.take()?)),
                INT64 => Value::Int64(i64::from_le_bytes(self.take()?)),
                other => bail!("unknown value type {other:#04x}"),
            };
            map.0.push((key, value));
        }
    }
}

/// Reads a binary KeyValues file: a list of entries ended by `0x08`.
pub fn parse_binary(data: &[u8]) -> Result<Map> {
    let mut reader = Reader { data, pos: 0 };
    let map = reader.map(0)?;
    if reader.pos != data.len() {
        bail!("unexpected data after the end");
    }
    Ok(map)
}

fn write_map(out: &mut Vec<u8>, map: &Map) {
    for (key, value) in &map.0 {
        let kind = match value {
            Value::Map(_) => MAP,
            Value::String(_) => STRING,
            Value::Int32(_) => INT32,
            Value::Float32(_) => FLOAT32,
            Value::Pointer(_) => POINTER,
            Value::WideString(_) => WIDE_STRING,
            Value::Color(_) => COLOR,
            Value::UInt64(_) => UINT64,
            Value::Int64(_) => INT64,
        };
        out.push(kind);
        out.extend_from_slice(key);
        out.push(0);
        match value {
            Value::Map(m) => write_map(out, m),
            Value::String(s) => {
                out.extend_from_slice(s);
                out.push(0);
            }
            Value::Int32(n) => out.extend_from_slice(&n.to_le_bytes()),
            Value::Float32(b) | Value::Pointer(b) | Value::Color(b) => out.extend_from_slice(b),
            Value::WideString(w) => {
                for unit in w.iter().chain(std::iter::once(&0)) {
                    out.extend_from_slice(&unit.to_le_bytes());
                }
            }
            Value::UInt64(n) => out.extend_from_slice(&n.to_le_bytes()),
            Value::Int64(n) => out.extend_from_slice(&n.to_le_bytes()),
        }
    }
    out.push(END);
}

pub fn write_binary(map: &Map) -> Vec<u8> {
    let mut out = Vec::new();
    write_map(&mut out, map);
    out
}

/// A node of a text KeyValues file.
#[derive(Debug, Clone, PartialEq)]
pub enum Text {
    Value(String),
    Map(Vec<(String, Text)>),
}

impl Text {
    pub fn get(&self, key: &str) -> Option<&Text> {
        match self {
            Text::Map(entries) => entries.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v),
            Text::Value(_) => None,
        }
    }

    pub fn entries(&self) -> &[(String, Text)] {
        match self {
            Text::Map(entries) => entries,
            Text::Value(_) => &[],
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Text::Value(s) => Some(s),
            Text::Map(_) => None,
        }
    }
}

enum Token {
    Str(String),
    Open,
    Close,
}

fn tokenize(text: &str) -> Result<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => tokens.push(Token::Open),
            '}' => tokens.push(Token::Close),
            '"' => {
                let mut s = String::new();
                loop {
                    match chars.next() {
                        None => bail!("a string is not terminated"),
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(other) => s.push(other),
                            None => bail!("a string is not terminated"),
                        },
                        Some(other) => s.push(other),
                    }
                }
                tokens.push(Token::Str(s));
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            _ => {
                // Unquoted token (rare in Steam's files).
                let mut s = String::from(c);
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() || next == '{' || next == '}' || next == '"' {
                        break;
                    }
                    s.push(next);
                    chars.next();
                }
                tokens.push(Token::Str(s));
            }
        }
    }
    Ok(tokens)
}

/// Reads a text KeyValues file into one map of its top-level entries.
pub fn parse_text(text: &str) -> Result<Text> {
    let tokens = tokenize(text.trim_start_matches('\u{feff}'))?;
    let mut stack: Vec<Vec<(String, Text)>> = vec![Vec::new()];
    let mut key: Option<String> = None;
    let mut keys: Vec<String> = Vec::new();
    for token in tokens {
        match token {
            Token::Str(s) => match key.take() {
                None => key = Some(s),
                Some(k) => stack.last_mut().expect("stack is never empty").push((k, Text::Value(s))),
            },
            Token::Open => {
                let Some(k) = key.take() else { bail!("a block has no name") };
                keys.push(k);
                stack.push(Vec::new());
            }
            Token::Close => {
                if key.is_some() || stack.len() < 2 {
                    bail!("unbalanced braces");
                }
                let entries = stack.pop().expect("checked above");
                let k = keys.pop().expect("one key per open block");
                stack.last_mut().expect("checked above").push((k, Text::Map(entries)));
            }
        }
    }
    if stack.len() != 1 || key.is_some() {
        bail!("the file ends too early");
    }
    Ok(Text::Map(stack.pop().expect("checked above")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `shortcuts.vdf` as Steam writes it, with one shortcut.
    fn sample() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(b"\x00shortcuts\x00");
        d.extend_from_slice(b"\x000\x00");
        d.extend_from_slice(b"\x02appid\x00");
        d.extend_from_slice(&(-1_234_567_890i32).to_le_bytes());
        d.extend_from_slice(b"\x01AppName\x00Some Game\x00");
        d.extend_from_slice(b"\x01Exe\x00\"C:\\Games\\game.exe\"\x00");
        d.extend_from_slice(b"\x02IsHidden\x00\x00\x00\x00\x00");
        d.extend_from_slice(b"\x07Weird\x00\x01\x02\x03\x04\x05\x06\x07\x08");
        d.extend_from_slice(b"\x00tags\x00\x010\x00Favorites\x00\x08");
        d.extend_from_slice(b"\x08");
        d.extend_from_slice(b"\x08\x08");
        d
    }

    #[test]
    fn binary_round_trip() {
        let data = sample();
        let map = parse_binary(&data).unwrap();
        assert_eq!(write_binary(&map), data);
        let entry = map.map("shortcuts").unwrap().map("0").unwrap();
        assert_eq!(entry.str("appname").as_deref(), Some("Some Game"));
        assert_eq!(entry.int("AppID"), Some(-1_234_567_890));
        assert_eq!(entry.map("tags").unwrap().str("0").as_deref(), Some("Favorites"));
    }

    #[test]
    fn binary_rejects_damage() {
        let data = sample();
        assert!(parse_binary(&data[..data.len() - 1]).is_err());
        assert!(parse_binary(&[0x09, b'x', 0, 0x08]).is_err());
        let mut extra = data.clone();
        extra.push(0);
        assert!(parse_binary(&extra).is_err());
    }

    #[test]
    fn set_keeps_spelling_and_order() {
        let mut map = Map::default();
        map.0.push((b"appname".to_vec(), string("Old")));
        map.set("AppName", string("New"));
        map.set("Exe", string("x"));
        assert_eq!(map.0[0].0, b"appname");
        assert_eq!(map.str("APPNAME").as_deref(), Some("New"));
        assert_eq!(map.0.len(), 2);
    }

    #[test]
    fn text_files() {
        let text = "\u{feff}\"users\"\n{\n\t\"76561197960287930\"\n\t{\n\t\t\"AccountName\"\t\t\"gabe\"\n\t\t\
                    \"PersonaName\"\t\t\"Ga \\\"be\\\"\"\n\t\t\"MostRecent\"\t\t\"1\"\n\t}\n}\n";
        let root = parse_text(text).unwrap();
        let users = root.get("users").unwrap();
        let (id, user) = &users.entries()[0];
        assert_eq!(id, "76561197960287930");
        assert_eq!(user.get("personaname").unwrap().as_str(), Some("Ga \"be\""));
        assert_eq!(user.get("MostRecent").unwrap().as_str(), Some("1"));
        assert!(parse_text("\"a\" { \"b\" ").is_err());
        assert!(parse_text("\"a\" } ").is_err());
    }
}
