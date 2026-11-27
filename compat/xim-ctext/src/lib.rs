//! Expose the corrected upstream COMPOUND_TEXT decoder to GPUI's XIM client.
#![no_std]

extern crate alloc;

use alloc::string::String;
pub use upstream::{CText, DecodeError, utf8_to_compound_text};

/// COMPOUND_TEXT starts in Latin-1. Charset designators take effect after ESC.
pub fn compound_text_to_utf8(bytes: &[u8]) -> Result<String, DecodeError> {
    let mut chunks = bytes.split(|&byte| byte == 0x1b);
    let plain = chunks.next().unwrap_or_default();
    let mut text: String = plain.iter().copied().map(char::from).collect();
    let mut start = plain.len();
    for chunk in chunks {
        let end = start + 1 + chunk.len();
        if let Some(latin1) = chunk.strip_prefix(b"%@") {
            text.extend(latin1.iter().copied().map(char::from));
        } else {
            text.push_str(&upstream::compound_text_to_utf8(&bytes[start..end])?);
        }
        start = end;
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_latin1_around_utf8_designations() {
        assert_eq!(compound_text_to_utf8(b"\xb4").unwrap(), "´");
        assert_eq!(compound_text_to_utf8(b"$(x)").unwrap(), "$(x)");
        assert_eq!(
            compound_text_to_utf8(b"%G\x1b%G\xe6\x97\xa5\x1b%@abc\xb4").unwrap(),
            "%G日abc´"
        );
    }
}
