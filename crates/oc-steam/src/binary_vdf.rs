//! Read-only parser for Valve's binary KeyValues format (for example Steam's
//! `shortcuts.vdf`).
//!
//! The parser is bounded in input size, nesting depth, entry count and string
//! length. Any malformed or oversized input returns an error and never
//! panics. Numeric values are represented as decimal strings in the shared
//! [`Block`]/[`Value`] model so callers do not need a second value type.

use super::vdf::{Block, Value};
use std::fmt;

/// Maximum accepted binary VDF document size.
pub const MAX_BINARY_VDF_BYTES: usize = 16 * 1024 * 1024;
/// Maximum nested blocks accepted.
pub const MAX_BINARY_NESTING_DEPTH: usize = 32;
/// Maximum total entries accepted in one document.
pub const MAX_BINARY_ENTRIES: usize = 100_000;
/// Maximum bytes in one key or string value.
pub const MAX_BINARY_STRING_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryParseError {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for BinaryParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "offset {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for BinaryParseError {}

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
    entries: usize,
}

/// Parses a binary KeyValues document into its top-level [`Block`].
pub fn parse_binary(input: &[u8]) -> Result<Block, BinaryParseError> {
    if input.len() > MAX_BINARY_VDF_BYTES {
        return Err(BinaryParseError {
            offset: 0,
            message: format!(
                "binary VDF document is too large ({} bytes, maximum {MAX_BINARY_VDF_BYTES})",
                input.len()
            ),
        });
    }
    let mut parser = Parser {
        input,
        pos: 0,
        entries: 0,
    };
    parser.parse_entries(0)
}

impl<'a> Parser<'a> {
    fn error<T>(&self, message: impl Into<String>) -> Result<T, BinaryParseError> {
        Err(BinaryParseError {
            offset: self.pos,
            message: message.into(),
        })
    }

    fn read_u8(&mut self) -> Result<u8, BinaryParseError> {
        let Some(byte) = self.input.get(self.pos).copied() else {
            return self.error("unexpected end of file");
        };
        self.pos += 1;
        Ok(byte)
    }

    fn read_exact(&mut self, len: usize) -> Result<&'a [u8], BinaryParseError> {
        let end = self.pos.checked_add(len).ok_or_else(|| BinaryParseError {
            offset: self.pos,
            message: "length overflow".to_string(),
        })?;
        if end > self.input.len() {
            return self.error("unexpected end of file");
        }
        let slice = &self.input[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_cstring(&mut self, what: &str) -> Result<String, BinaryParseError> {
        let start = self.pos;
        let limit = start
            .saturating_add(MAX_BINARY_STRING_BYTES + 1)
            .min(self.input.len());
        let mut end = None;
        for (index, byte) in self.input[start..limit].iter().enumerate() {
            if *byte == 0 {
                end = Some(start + index);
                break;
            }
        }
        let Some(end) = end else {
            return self.error(format!("unterminated {what} or string too long"));
        };
        let bytes = &self.input[start..end];
        self.pos = end + 1;
        // Invalid UTF-8 in one string (for example one shortcut name) must
        // not discard the whole document and hide the other entries. Decode
        // lossily; callers that care can reject the replacement character.
        let _ = what;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    fn count_entry(&mut self) -> Result<(), BinaryParseError> {
        self.entries += 1;
        if self.entries > MAX_BINARY_ENTRIES {
            return self.error(format!(
                "binary VDF has more than {MAX_BINARY_ENTRIES} entries"
            ));
        }
        Ok(())
    }

    fn parse_entries(&mut self, depth: usize) -> Result<Block, BinaryParseError> {
        let mut block = Block::new();
        loop {
            if self.pos >= self.input.len() {
                return Ok(block);
            }
            let type_start = self.pos;
            let kind = self.read_u8()?;
            match kind {
                0x08 => return Ok(block),
                0x00 => {
                    let key = self.read_cstring("key")?;
                    self.count_entry()?;
                    if depth >= MAX_BINARY_NESTING_DEPTH {
                        return self.error(format!(
                            "binary VDF nesting exceeds {MAX_BINARY_NESTING_DEPTH}"
                        ));
                    }
                    let child = self.parse_entries(depth + 1)?;
                    block.entries.push((key, Value::Block(child)));
                }
                0x01 => {
                    let key = self.read_cstring("key")?;
                    let value = self.read_cstring("string value")?;
                    self.count_entry()?;
                    block.entries.push((key, Value::String(value)));
                }
                0x02 => {
                    let key = self.read_cstring("key")?;
                    let bytes = self.read_exact(4)?;
                    // Steam stores a non-Steam shortcut's `AppId` as a signed
                    // int32 whose high bit is set; CompatToolMapping keys are
                    // the unsigned 32-bit decimal form. Represent the bit
                    // pattern unsigned so the two can be matched.
                    let value = i32::from_le_bytes(bytes.try_into().expect("4 bytes")) as u32;
                    self.count_entry()?;
                    block.entries.push((key, Value::String(value.to_string())));
                }
                0x03 => {
                    let key = self.read_cstring("key")?;
                    let bytes = self.read_exact(4)?;
                    let value = f32::from_le_bytes(bytes.try_into().expect("4 bytes"));
                    self.count_entry()?;
                    block.entries.push((key, Value::String(value.to_string())));
                }
                0x04 | 0x06 => {
                    let key = self.read_cstring("key")?;
                    let bytes = self.read_exact(4)?;
                    let value = u32::from_le_bytes(bytes.try_into().expect("4 bytes"));
                    self.count_entry()?;
                    block.entries.push((key, Value::String(value.to_string())));
                }
                0x05 => {
                    let key = self.read_cstring("key")?;
                    let value = self.read_wide_string()?;
                    self.count_entry()?;
                    block.entries.push((key, Value::String(value)));
                }
                0x07 => {
                    let key = self.read_cstring("key")?;
                    let bytes = self.read_exact(8)?;
                    let value = u64::from_le_bytes(bytes.try_into().expect("8 bytes"));
                    self.count_entry()?;
                    block.entries.push((key, Value::String(value.to_string())));
                }
                0x0a => {
                    let key = self.read_cstring("key")?;
                    let bytes = self.read_exact(8)?;
                    let value = i64::from_le_bytes(bytes.try_into().expect("8 bytes"));
                    self.count_entry()?;
                    block.entries.push((key, Value::String(value.to_string())));
                }
                other => {
                    self.pos = type_start;
                    return self.error(format!("unsupported binary VDF type 0x{other:02x}"));
                }
            }
        }
    }

    fn read_wide_string(&mut self) -> Result<String, BinaryParseError> {
        let max_units = MAX_BINARY_STRING_BYTES / 2;
        let mut units = Vec::new();
        for _ in 0..max_units {
            let bytes = self.read_exact(2)?;
            let unit = u16::from_le_bytes([bytes[0], bytes[1]]);
            if unit == 0 {
                return Ok(String::from_utf16_lossy(&units));
            }
            units.push(unit);
        }
        self.error("wide string too long or unterminated")
    }
}
