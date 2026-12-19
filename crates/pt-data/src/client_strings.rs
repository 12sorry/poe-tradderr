//! Parser for the `client_strings.js` files the upstream data repository publishes.
//!
//! Upstream keeps these as a JavaScript object literal (single quotes, regular expression literals,
//! arrays), which is convenient for the browser and awkward for everything else. This module reads
//! that subset of JavaScript and exposes it as a plain map, so the Rust side never needs a JS engine.
//!
//! Supported values: strings (`'a'`, `"a"`), regular expression literals (`/a/g`), arrays of those,
//! numbers and booleans. Anything else is rejected with the byte offset, because a silent misread of
//! a client string would break item parsing in a very confusing way.

use std::collections::HashMap;
use std::fmt;

/// A value from the client string dictionary.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    /// Regular expression source and flags, e.g. `(" \(Tier (\d+)\)$", "")`.
    Pattern(String, String),
    List(Vec<Value>),
    Number(f64),
    Bool(bool),
}

impl Value {
    /// The value as text if it is a plain string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The value as a regular expression source and flags.
    pub fn as_pattern(&self) -> Option<(&str, &str)> {
        match self {
            Value::Pattern(source, flags) => Some((source, flags)),
            _ => None,
        }
    }

    /// The value as a list of strings.
    pub fn as_str_list(&self) -> Option<Vec<&str>> {
        match self {
            Value::List(items) => items.iter().map(Value::as_str).collect(),
            _ => None,
        }
    }
}

/// Every string the game client prints, keyed by its upstream name.
#[derive(Debug, Clone, Default)]
pub struct ClientStrings {
    values: HashMap<String, Value>,
}

impl ClientStrings {
    pub fn parse(source: &str) -> Result<Self, Error> {
        let mut cursor = Cursor::new(source);
        cursor.skip_trivia();

        // `export default { ... }` or a bare object literal.
        if cursor.starts_with("export default") {
            cursor.bump("export default".len());
        }
        cursor.skip_trivia();

        let values = cursor.object()?;
        cursor.skip_trivia();
        // The file ends with an optional `;`.
        if cursor.peek() == Some(';') {
            cursor.bump(1);
        }
        cursor.skip_trivia();
        if !cursor.at_end() {
            return Err(cursor.error("trailing characters after the object"));
        }

        Ok(Self { values })
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    /// A plain string, with the name in the error so a missing key is easy to find.
    pub fn text(&self, key: &str) -> Result<&str, Error> {
        match self.values.get(key) {
            Some(Value::Text(text)) => Ok(text),
            Some(other) => Err(Error::new(format!("{key} is not a string: {other:?}"))),
            None => Err(Error::new(format!("{key} is missing"))),
        }
    }

    pub fn pattern(&self, key: &str) -> Result<(&str, &str), Error> {
        match self.values.get(key) {
            Some(Value::Pattern(source, flags)) => Ok((source, flags)),
            Some(other) => Err(Error::new(format!(
                "{key} is not a regular expression: {other:?}"
            ))),
            None => Err(Error::new(format!("{key} is missing"))),
        }
    }

    pub fn list(&self, key: &str) -> Result<Vec<&str>, Error> {
        match self.values.get(key).and_then(Value::as_str_list) {
            Some(items) => Ok(items),
            None => Err(Error::new(format!("{key} is not a list of strings"))),
        }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    message: String,
    offset: Option<usize>,
}

impl Error {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            offset: None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.offset {
            Some(offset) => write!(f, "{} at byte {offset}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for Error {}

struct Cursor<'a> {
    source: &'a str,
    rest: &'a str,
    offset: usize,
}

impl<'a> Cursor<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            rest: source,
            offset: 0,
        }
    }

    fn at_end(&self) -> bool {
        self.rest.is_empty()
    }

    fn peek(&self) -> Option<char> {
        self.rest.chars().next()
    }

    fn bump(&mut self, len: usize) {
        self.rest = &self.rest[len..];
        self.offset += len;
    }

    fn bump_char(&mut self) {
        let len = self.peek().map_or(0, char::len_utf8);
        self.bump(len);
    }

    fn starts_with(&self, text: &str) -> bool {
        self.rest.starts_with(text)
    }

    fn error(&self, message: impl Into<String>) -> Error {
        Error {
            message: message.into(),
            offset: Some(self.offset),
        }
    }

    fn skip_trivia(&mut self) {
        loop {
            let trimmed = self.rest.trim_start();
            self.offset += self.rest.len() - trimmed.len();
            self.rest = trimmed;

            if self.rest.starts_with("//") {
                match self.rest.find('\n') {
                    Some(index) => self.bump(index + 1),
                    None => self.bump(self.rest.len()),
                }
            } else if self.rest.starts_with("/*") {
                match self.rest.find("*/") {
                    Some(index) => self.bump(index + 2),
                    None => self.bump(self.rest.len()),
                }
            } else {
                return;
            }
        }
    }

    fn expect(&mut self, byte: char) -> Result<(), Error> {
        match self.peek() {
            Some(found) if found == byte => {
                self.bump_char();
                Ok(())
            }
            Some(found) => Err(self.error(format!("expected {byte:?}, found {found:?}"))),
            None => Err(self.error(format!("expected {byte:?}, found the end of the file"))),
        }
    }

    fn object(&mut self) -> Result<HashMap<String, Value>, Error> {
        self.expect('{')?;
        let mut values = HashMap::new();

        loop {
            self.skip_trivia();
            match self.peek() {
                Some('}') => {
                    self.bump_char();
                    return Ok(values);
                }
                Some(_) => {}
                None => return Err(self.error("unterminated object")),
            }

            let key = self.key()?;
            self.skip_trivia();
            self.expect(':')?;
            self.skip_trivia();
            let value = self.value()?;
            values.insert(key, value);

            self.skip_trivia();
            match self.peek() {
                Some(',') => self.bump_char(),
                Some('}') => {}
                Some(found) => {
                    return Err(self.error(format!("expected ',' or '}}', found {found:?}")));
                }
                None => return Err(self.error("unterminated object")),
            }
        }
    }

    /// An unquoted key, or a quoted one for the odd emoji key in the translations.
    fn key(&mut self) -> Result<String, Error> {
        if matches!(self.peek(), Some('\'') | Some('"')) {
            return self.string();
        }

        let start = self.rest;
        let end = start
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .unwrap_or(start.len());
        if end == 0 {
            return Err(self.error("expected a key"));
        }
        let key = start[..end].to_owned();
        self.bump(end);
        Ok(key)
    }

    fn value(&mut self) -> Result<Value, Error> {
        match self.peek() {
            Some('\'') | Some('"') => Ok(Value::Text(self.string()?)),
            Some('/') => self.regex(),
            Some('[') => self.list(),
            Some('t') if self.starts_with("true") => {
                self.bump(4);
                Ok(Value::Bool(true))
            }
            Some('f') if self.starts_with("false") => {
                self.bump(5);
                Ok(Value::Bool(false))
            }
            Some(c) if c.is_ascii_digit() || c == '-' || c == '+' => self.number(),
            Some(c) => Err(self.error(format!("unsupported value starting with {c:?}"))),
            None => Err(self.error("expected a value")),
        }
    }

    fn list(&mut self) -> Result<Value, Error> {
        self.expect('[')?;
        let mut items = Vec::new();

        loop {
            self.skip_trivia();
            match self.peek() {
                Some(']') => {
                    self.bump_char();
                    return Ok(Value::List(items));
                }
                Some(',') => {
                    self.bump_char();
                    continue;
                }
                Some(_) => {}
                None => return Err(self.error("unterminated array")),
            }

            // Arrays in these files hold strings and regexes.
            items.push(self.value()?);
            self.skip_trivia();
            match self.peek() {
                Some(',') | Some(']') => {}
                Some(found) => {
                    return Err(self.error(format!("expected ',' or ']', found {found:?}")));
                }
                None => return Err(self.error("unterminated array")),
            }
        }
    }

    fn number(&mut self) -> Result<Value, Error> {
        let start = self.rest;
        let end = start
            .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')))
            .unwrap_or(start.len());
        if end == 0 {
            return Err(self.error("expected a number"));
        }
        let text = &start[..end];
        let value = text
            .parse::<f64>()
            .map_err(|_| self.error(format!("invalid number {text:?}")))?;
        self.bump(end);
        Ok(Value::Number(value))
    }

    fn string(&mut self) -> Result<String, Error> {
        let quote = self.peek().expect("caller checks the quote");
        self.bump_char();

        let mut text = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(self.error("unterminated string"));
            };

            match c {
                c if c == quote => {
                    self.bump_char();
                    return Ok(text);
                }
                '\\' => {
                    self.bump_char();
                    let Some(escaped) = self.peek() else {
                        return Err(self.error("unterminated escape"));
                    };
                    self.bump_char();
                    match escaped {
                        'n' => text.push('\n'),
                        't' => text.push('\t'),
                        'r' => text.push('\r'),
                        '0' => text.push('\0'),
                        other => text.push(other),
                    }
                }
                '\n' => return Err(self.error("newline inside a string")),
                other => {
                    text.push(other);
                    self.bump_char();
                }
            }
        }
    }

    fn regex(&mut self) -> Result<Value, Error> {
        self.expect('/')?;
        let mut source = String::new();
        let mut in_class = false;

        loop {
            let Some(c) = self.peek() else {
                return Err(self.error("unterminated regular expression"));
            };

            match c {
                '\\' => {
                    self.bump_char();
                    let Some(escaped) = self.peek() else {
                        return Err(self.error("unterminated escape"));
                    };
                    source.push('\\');
                    source.push(escaped);
                    self.bump_char();
                }
                '[' => {
                    in_class = true;
                    source.push(c);
                    self.bump_char();
                }
                ']' => {
                    in_class = false;
                    source.push(c);
                    self.bump_char();
                }
                '/' if !in_class => {
                    self.bump_char();
                    let start = self.rest;
                    let end = start
                        .find(|c: char| !c.is_ascii_alphabetic())
                        .unwrap_or(start.len());
                    let flags = start[..end].to_owned();
                    self.bump(end);
                    return Ok(Value::Pattern(source, flags));
                }
                '\n' => return Err(self.error("newline inside a regular expression")),
                other => {
                    source.push(other);
                    self.bump_char();
                }
            }
        }
    }
}

impl fmt::Debug for Cursor<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cursor({} of {} bytes)", self.offset, self.source.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_strings_patterns_and_lists() {
        let source = r#"
            // @ts-check
            export default {
              RARITY_NORMAL: 'Normal',
              ITEM_CLASS: "Item Class: ",
              MAP_TIER: / \(Tier (\d+)\)$/g,
              VEILED_MODS: ['Chosen', "of the Order"],
              FLAG: true,
              LEVEL: -1,
            };
        "#;

        let strings = ClientStrings::parse(source).expect("the file parses");
        assert_eq!(strings.text("RARITY_NORMAL").unwrap(), "Normal");
        assert_eq!(strings.text("ITEM_CLASS").unwrap(), "Item Class: ");
        assert_eq!(
            strings.pattern("MAP_TIER").unwrap(),
            (r" \(Tier (\d+)\)$", "g")
        );
        assert_eq!(
            strings.list("VEILED_MODS").unwrap(),
            ["Chosen", "of the Order"]
        );
        assert_eq!(strings.get("FLAG"), Some(&Value::Bool(true)));
        assert_eq!(strings.get("LEVEL"), Some(&Value::Number(-1.0)));
    }

    #[test]
    fn keeps_escapes_and_regex_slashes() {
        let source = r#"export default { A: 'it\'s', B: /a\/b[/]c/i }"#;
        let strings = ClientStrings::parse(source).expect("the file parses");
        assert_eq!(strings.text("A").unwrap(), "it's");
        assert_eq!(strings.pattern("B").unwrap(), (r"a\/b[/]c", "i"));
    }

    #[test]
    fn rejects_broken_input_with_a_position() {
        let error = ClientStrings::parse("export default { A: 'x' ").unwrap_err();
        assert!(error.to_string().contains("byte"), "{error}");
    }

    #[test]
    fn reads_the_real_snapshot() {
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data"));
        for game in [crate::Game::Poe1, crate::Game::Poe2] {
            let path = crate::snapshot_dir(root, game, "en").join("client_strings.js");
            let Ok(source) = std::fs::read_to_string(&path) else {
                if std::env::var_os("PT_REQUIRE_DATA").is_some() || std::env::var_os("CI").is_some()
                {
                    panic!(
                        "missing {game} client_strings.js at {}; run `cargo data-sync`",
                        path.display()
                    );
                }
                // The snapshot is gitignored; `cargo data-sync` fetches it.
                continue;
            };

            let strings = ClientStrings::parse(&source).expect("the snapshot parses");
            assert_eq!(strings.text("ITEM_CLASS").unwrap(), "Item Class: ");
            assert_eq!(strings.text("RARITY_RARE").unwrap(), "Rare");
            assert!(strings.text("VEILED_MODS").is_err());
            match game {
                crate::Game::Poe1 => assert_eq!(strings.list("VEILED_MODS").unwrap().len(), 23),
                crate::Game::Poe2 => assert!(!strings.list("VEILED_MODS").unwrap().is_empty()),
            }
        }
    }
}
