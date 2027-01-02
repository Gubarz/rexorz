use anyhow::{Context, Result, bail};
use serde::Deserialize;

const APC_PREFIX: &[u8] = b"\x1b_rex1;";
const MAX_METADATA_BYTES: usize = 1024 * 1024;

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Theme {
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub cursor: Option<String>,
    pub scheme: Option<String>,
    pub palette: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum StreamEvent<'a> {
    Vt(&'a [u8]),
    Resize {
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    },
    Theme(Theme),
    ChildExited {
        exit_code: i64,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Metadata {
    Resize {
        cols: u16,
        rows: u16,
        #[serde(default)]
        cell_width_px: u32,
        #[serde(default)]
        cell_height_px: u32,
    },
    Theme(Theme),
    ChildExited {
        exit_code: i64,
    },
    #[serde(other)]
    Unknown,
}

enum Record {
    Nonce(usize),
    Payload(Vec<u8>),
    Skip,
}

/// Splits the post-snapshot byte stream at nonce-tagged Rex APCs.
/// Retain the parser when resuming a stream, including during a partial APC.
pub struct StreamParser {
    nonce_prefix: Vec<u8>,
    prefix_len: usize,
    record: Option<Record>,
    record_escape: bool,
}

impl StreamParser {
    pub fn new(nonce: u64) -> Self {
        Self {
            nonce_prefix: format!("{nonce};").into_bytes(),
            prefix_len: 0,
            record: None,
            record_escape: false,
        }
    }

    pub fn feed(
        &mut self,
        mut bytes: &[u8],
        mut emit: impl FnMut(StreamEvent<'_>) -> Result<()>,
    ) -> Result<()> {
        while let Some(&byte) = bytes.first() {
            if let Some(record) = &mut self.record {
                if self.record_escape {
                    self.record_escape = false;
                    if byte == b'\\' {
                        if let Some(Record::Payload(payload)) = self.record.take() {
                            Self::emit_metadata(&payload, &mut emit)?;
                        }
                    } else {
                        // ESC also starts a fresh VT sequence if the APC was interrupted.
                        self.record = None;
                        self.prefix_len = 1;
                        continue;
                    }
                } else if byte == 0x1b {
                    self.record_escape = true;
                } else if matches!(byte, 0x18 | 0x1a) {
                    self.record = None;
                    emit(StreamEvent::Vt(&bytes[..1]))?;
                } else {
                    match record {
                        Record::Nonce(index) if byte == self.nonce_prefix[*index] => {
                            *index += 1;
                            if *index == self.nonce_prefix.len() {
                                *record = Record::Payload(Vec::new());
                            }
                        }
                        Record::Nonce(_) => *record = Record::Skip,
                        Record::Payload(payload) => {
                            if payload.len() == MAX_METADATA_BYTES {
                                bail!("Rex terminal metadata exceeds {MAX_METADATA_BYTES} bytes");
                            }
                            payload.push(byte);
                        }
                        Record::Skip => {}
                    }
                }
                bytes = &bytes[1..];
            } else if self.prefix_len == 0 {
                // Deliver ordinary VT, including its ANSI escapes, in one write.
                // Only a Rex record or a possible prefix at the chunk boundary
                // needs to interrupt Ghostty's byte stream.
                if let Some(at) = memchr::memmem::find(bytes, APC_PREFIX) {
                    if at > 0 {
                        emit(StreamEvent::Vt(&bytes[..at]))?;
                    }
                    self.record = Some(Record::Nonce(0));
                    bytes = &bytes[at + APC_PREFIX.len()..];
                } else {
                    let tail = &bytes[bytes.len().saturating_sub(APC_PREFIX.len() - 1)..];
                    if let Some(at) = memchr::memrchr(0x1b, tail)
                        && APC_PREFIX.starts_with(&tail[at..])
                    {
                        self.prefix_len = tail.len() - at;
                    }
                    let end = bytes.len() - self.prefix_len;
                    if end > 0 {
                        emit(StreamEvent::Vt(&bytes[..end]))?;
                    }
                    break;
                }
            } else if byte == APC_PREFIX[self.prefix_len] {
                self.prefix_len += 1;
                bytes = &bytes[1..];
                if self.prefix_len == APC_PREFIX.len() {
                    self.prefix_len = 0;
                    self.record = Some(Record::Nonce(0));
                }
            } else {
                // The prefix may span several WebSocket messages. Replay a failed
                // match exactly and consider the mismatching byte as a new prefix.
                emit(StreamEvent::Vt(&APC_PREFIX[..self.prefix_len]))?;
                self.prefix_len = 0;
            }
        }
        Ok(())
    }

    fn emit_metadata(
        payload: &[u8],
        emit: &mut impl FnMut(StreamEvent<'_>) -> Result<()>,
    ) -> Result<()> {
        let metadata = serde_json::from_slice(payload).context("decoding Rex terminal metadata")?;
        let event = match metadata {
            Metadata::Resize {
                cols,
                rows,
                cell_width_px,
                cell_height_px,
            } => {
                if cols == 0 || rows == 0 {
                    bail!("Rex terminal resize has zero dimensions");
                }
                StreamEvent::Resize {
                    cols,
                    rows,
                    cell_width_px,
                    cell_height_px,
                }
            }
            Metadata::Theme(theme) => StreamEvent::Theme(theme),
            Metadata::ChildExited { exit_code } => StreamEvent::ChildExited { exit_code },
            Metadata::Unknown => return Ok(()),
        };
        emit(event)
    }
}

#[cfg(test)]
mod tests {
    use super::{StreamEvent, StreamParser, Theme};
    use anyhow::Result;

    #[derive(Debug, PartialEq)]
    enum Seen {
        Vt(Vec<u8>),
        Resize(u16, u16, u32, u32),
        Theme(Theme),
        Exit(i64),
    }

    fn parse_chunks(chunks: &[&[u8]]) -> Result<Vec<Seen>> {
        let mut parser = StreamParser::new(123);
        let mut events = Vec::new();
        for chunk in chunks {
            parser.feed(chunk, |event| {
                match event {
                    StreamEvent::Vt(bytes) => match events.last_mut() {
                        Some(Seen::Vt(run)) => run.extend_from_slice(bytes),
                        _ => events.push(Seen::Vt(bytes.to_vec())),
                    },
                    StreamEvent::Resize {
                        cols,
                        rows,
                        cell_width_px,
                        cell_height_px,
                    } => {
                        events.push(Seen::Resize(cols, rows, cell_width_px, cell_height_px));
                    }
                    StreamEvent::Theme(theme) => events.push(Seen::Theme(theme)),
                    StreamEvent::ChildExited { exit_code } => events.push(Seen::Exit(exit_code)),
                }
                Ok(())
            })?;
        }
        Ok(events)
    }

    #[test]
    fn mixed_stream_is_ordered_at_every_split() {
        let input = b"A\x1b_rex1;123;{\"type\":\"resize\",\"cols\":90,\"rows\":21,\"owner\":null}\x1b\\B\x1b_rex1;123;{\"type\":\"theme\",\"cursor\":\"#aabbcc\"}\x1b\\C\x1b_rex1;123;{\"type\":\"child_exited\",\"exit_code\":17}\x1b\\D";
        let expected = vec![
            Seen::Vt(b"A".to_vec()),
            Seen::Resize(90, 21, 0, 0),
            Seen::Vt(b"B".to_vec()),
            Seen::Theme(Theme {
                cursor: Some("#aabbcc".into()),
                ..Theme::default()
            }),
            Seen::Vt(b"C".to_vec()),
            Seen::Exit(17),
            Seen::Vt(b"D".to_vec()),
        ];
        for split in 0..=input.len() {
            assert_eq!(
                parse_chunks(&[&input[..split], &input[split..]]).unwrap(),
                expected
            );
        }
        assert_eq!(
            parse_chunks(&input.chunks(1).collect::<Vec<_>>()).unwrap(),
            expected
        );
    }

    #[test]
    fn preserves_foreign_apc_and_vt_and_skips_unknown_rex_records() {
        let ordinary =
            b"\xf0\x9f\x99\x82\x1b[31m\x1b_Gkitty\x1b\\\x1b_rex2;something\x1b\\\x1b\x1b[0m";
        let mut input = ordinary.to_vec();
        input.extend_from_slice(
            b"\x1b_rex1;1234;bad-json\x1b\\\x1b_rex1;123;{\"type\":\"future\",\"x\":[]}\x1b\\done",
        );
        let mut expected = ordinary.to_vec();
        expected.extend_from_slice(b"done");
        assert_eq!(
            parse_chunks(&input.chunks(1).collect::<Vec<_>>()).unwrap(),
            vec![Seen::Vt(expected)]
        );
    }

    #[test]
    fn escape_interrupting_a_record_starts_a_new_vt_sequence() {
        let input = b"\x1b_rex1;0;incomplete\x1b[31mnext";
        assert_eq!(
            parse_chunks(&[input]).unwrap(),
            parse_chunks(&[b"\x1b[31mnext"]).unwrap()
        );
    }

    #[test]
    fn ansi_frames_stay_in_one_vt_write_and_partial_rex_prefixes_stay_ordered() -> Result<()> {
        let frame = b"\x1b[H\x1b[32mabc\x1b[0m\x1b_Gimage\x1b\\\x1b_rex2;vt\x1b\\";
        let mut parser = StreamParser::new(123);
        let mut writes = 0;
        parser.feed(frame, |event| {
            assert_eq!(event, StreamEvent::Vt(frame));
            writes += 1;
            Ok(())
        })?;
        assert_eq!(writes, 1);

        let mut wire = frame.to_vec();
        wire.extend_from_slice(b"\x1b_rex1;999;ignored\x1b\\\x1b_rex1;123;{\"type\":\"child_exited\",\"exit_code\":7}\x1b\\");
        wire.extend_from_slice(frame);
        let expected = vec![
            Seen::Vt(frame.to_vec()),
            Seen::Exit(7),
            Seen::Vt(frame.to_vec()),
        ];
        for split in 0..=wire.len() {
            assert_eq!(parse_chunks(&[&wire[..split], &wire[split..]])?, expected);
        }
        Ok(())
    }
}
