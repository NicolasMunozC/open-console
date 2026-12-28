//! Parser for Valve's text KeyValues format (VDF and ACF).
//!
//! The parser reads a sequence of `"key" "value"` pairs and nested
//! `"key" { ... }` blocks. Quoted and unquoted tokens are accepted, quoted
//! strings decode the escapes `\\`, `\"`, `\n` and `\t`, `//` starts a line
//! comment outside strings, and key lookup is ASCII case-insensitive.
//! Malformed input returns a [`ParseError`] with its line and column; nesting
//! is bounded by [`MAX_NESTING_DEPTH`].

use std::fmt;

/// Maximum number of nested `{ ... }` blocks accepted by [`parse`].
pub const MAX_NESTING_DEPTH: usize = 64;

/// A parsed VDF value: either a string token or a nested block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    String(String),
    Block(Block),
}

/// An ordered set of key/value entries. Keys keep their original spelling;
/// lookups compare ASCII-case-insensitively.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Block {
    pub(crate) entries: Vec<(String, Value)>,
}

impl Block {
    /// Creates an empty block.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the entries in file order.
    pub fn entries(&self) -> &[(String, Value)] {
        &self.entries
    }

    /// Finds the last entry whose key matches case-insensitively.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.entries
            .iter()
            .rev()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
            .map(|(_, value)| value)
    }

    /// Finds a string entry whose key matches case-insensitively.
    pub fn get_str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Value::String(value)) => Some(value),
            _ => None,
        }
    }

    /// Finds a block entry whose key matches case-insensitively.
    pub fn get_block(&self, key: &str) -> Option<&Block> {
        match self.get(key) {
            Some(Value::Block(block)) => Some(block),
            _ => None,
        }
    }
}

/// A parse error located at a 1-based line and column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "line {}, column {}: {}",
            self.line, self.column, self.message
        )
    }
}

impl std::error::Error for ParseError {}

/// Parses a text VDF/ACF document into its top-level [`Block`].
pub fn parse(input: &str) -> Result<Block, ParseError> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut parser = Parser {
        chars: input.chars().collect(),
        pos: 0,
        line: 1,
        column: 1,
    };
    parser.parse_entries(0, None)
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    column: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<char> {
        self.chars.get(self.pos + 1).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(c)
    }

    fn error<T>(
        &self,
        line: usize,
        column: usize,
        message: impl Into<String>,
    ) -> Result<T, ParseError> {
        Err(ParseError {
            line,
            column,
            message: message.into(),
        })
    }

    fn error_here<T>(&self, message: impl Into<String>) -> Result<T, ParseError> {
        self.error(self.line, self.column, message)
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.bump();
            }
            if self.peek() == Some('/') && self.peek_next() == Some('/') {
                while let Some(c) = self.peek() {
                    if c == '\n' {
                        break;
                    }
                    self.bump();
                }
                continue;
            }
            break;
        }
    }

    fn parse_entries(
        &mut self,
        depth: usize,
        open_pos: Option<(usize, usize)>,
    ) -> Result<Block, ParseError> {
        let mut block = Block::new();
        loop {
            self.skip_ws_and_comments();
            match self.peek() {
                None => {
                    if let Some((line, column)) = open_pos {
                        return self.error(line, column, "unterminated block");
                    }
                    return Ok(block);
                }
                Some('}') => {
                    if open_pos.is_some() {
                        self.bump();
                        return Ok(block);
                    }
                    return self.error_here("unexpected '}'");
                }
                Some(_) => {}
            }

            let key = self.parse_token("key")?;
            self.skip_ws_and_comments();
            match self.peek() {
                Some('{') => {
                    if depth >= MAX_NESTING_DEPTH {
                        return self.error_here(format!(
                            "nesting depth exceeds maximum of {MAX_NESTING_DEPTH}"
                        ));
                    }
                    let open_line = self.line;
                    let open_column = self.column;
                    self.bump();
                    let child = self.parse_entries(depth + 1, Some((open_line, open_column)))?;
                    block.entries.push((key, Value::Block(child)));
                }
                None | Some('}') => {
                    return self.error_here(format!("expected value for key '{key}'"));
                }
                Some(_) => {
                    let value = self.parse_token("value")?;
                    block.entries.push((key, Value::String(value)));
                }
            }
        }
    }

    fn parse_token(&mut self, what: &str) -> Result<String, ParseError> {
        let start_line = self.line;
        let start_column = self.column;
        match self.peek() {
            None => self.error_here(format!("expected {what}, found end of input")),
            Some('"') => {
                self.bump();
                let mut value = String::new();
                loop {
                    let token_line = self.line;
                    let token_column = self.column;
                    match self.peek() {
                        None => {
                            return self.error(start_line, start_column, "unterminated string");
                        }
                        Some('"') => {
                            self.bump();
                            return Ok(value);
                        }
                        Some('\\') => {
                            self.bump();
                            match self.peek() {
                                Some('\\') => {
                                    self.bump();
                                    value.push('\\');
                                }
                                Some('"') => {
                                    self.bump();
                                    value.push('"');
                                }
                                Some('n') => {
                                    self.bump();
                                    value.push('\n');
                                }
                                Some('t') => {
                                    self.bump();
                                    value.push('\t');
                                }
                                Some(other) => {
                                    return self.error(
                                        token_line,
                                        token_column,
                                        format!("invalid escape sequence '\\{other}'"),
                                    );
                                }
                                None => {
                                    return self.error(
                                        start_line,
                                        start_column,
                                        "unterminated string",
                                    );
                                }
                            }
                        }
                        Some(c) => {
                            self.bump();
                            value.push(c);
                        }
                    }
                }
            }
            Some(c @ ('{' | '}')) => self.error(
                start_line,
                start_column,
                format!("expected {what}, found '{c}'"),
            ),
            Some(_) => {
                let mut value = String::new();
                loop {
                    match self.peek() {
                        None => break,
                        Some(c) if c.is_whitespace() || matches!(c, '{' | '}' | '"') => break,
                        Some('/') if self.peek_next() == Some('/') => break,
                        Some(c) => {
                            self.bump();
                            value.push(c);
                        }
                    }
                }
                if value.is_empty() {
                    self.error(start_line, start_column, format!("expected {what}"))
                } else {
                    Ok(value)
                }
            }
        }
    }
}
