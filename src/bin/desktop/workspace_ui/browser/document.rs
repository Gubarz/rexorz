use html5ever::{
    tendril::StrTendril,
    tokenizer::{
        BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, states::RawKind,
    },
};
use std::cell::RefCell;
use url::Url;

const MAX_BLOCKS: usize = 768;
const MAX_PARTS: usize = 2_048;
const MAX_TEXT: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Kind {
    #[default]
    Paragraph,
    Heading(u8),
    Preformatted,
    ListItem,
}

#[derive(Debug)]
pub(super) struct Part {
    pub(super) text: String,
    pub(super) link: Option<Url>,
}

#[derive(Debug, Default)]
pub(super) struct Block {
    pub(super) kind: Kind,
    pub(super) parts: Vec<Part>,
}

#[derive(Debug, Default)]
pub(super) struct Document {
    pub(super) title: String,
    pub(super) blocks: Vec<Block>,
}

struct Parser<'a> {
    base: &'a Url,
    document: Document,
    current: Block,
    link: Option<Url>,
    whitespace: bool,
    started: bool,
    in_head: bool,
    in_title: bool,
    hidden: bool,
    templates: usize,
    bytes: usize,
    parts: usize,
}

impl Parser<'_> {
    fn full(&self) -> bool {
        self.bytes >= MAX_TEXT
            || self.document.blocks.len() == MAX_BLOCKS
            || self.parts == MAX_PARTS
    }

    fn finish(&mut self) {
        let block = std::mem::take(&mut self.current);
        if !block.parts.is_empty() && self.document.blocks.len() < MAX_BLOCKS {
            self.document.blocks.push(block);
        }
        self.whitespace = false;
        self.started = false;
        self.link = None;
    }

    fn push(&mut self, ch: char) {
        let bytes = ch.len_utf8();
        if self.bytes + bytes > MAX_TEXT {
            self.bytes = MAX_TEXT;
            return;
        }
        if let Some(last) = self.current.parts.last_mut()
            && last.link == self.link
        {
            last.text.push(ch);
        } else if self.parts < MAX_PARTS {
            self.current.parts.push(Part {
                text: String::from(ch),
                link: self.link.clone(),
            });
            self.parts += 1;
        }
        self.bytes += bytes;
        self.started = true;
    }

    fn text(&mut self, text: &str) {
        if self.in_title {
            if self.document.title.len() < 2_048 {
                let limit =
                    text.floor_char_boundary((2_048 - self.document.title.len()).min(text.len()));
                self.document.title.push_str(&text[..limit]);
            }
            return;
        }
        if self.in_head {
            return;
        }
        for ch in text.chars() {
            if self.full() {
                break;
            }
            if self.current.kind == Kind::Preformatted {
                self.push(ch);
            } else if ch.is_whitespace() {
                self.whitespace |= self.started;
            } else {
                if std::mem::take(&mut self.whitespace) {
                    self.push(' ');
                }
                self.push(ch);
            }
        }
    }
}

struct Sink<'a>(RefCell<Parser<'a>>);

impl TokenSink for Sink<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        use TokenSinkResult::{Continue, Plaintext, RawData};
        let mut state = self.0.borrow_mut();
        if state.full() {
            return Continue;
        }
        match token {
            Token::TagToken(tag) if tag.kind == TagKind::StartTag => {
                let name = tag.name.as_ref();
                match name {
                    "script" | "style" | "textarea" | "iframe" | "xmp" | "noembed" | "noframes"
                    | "noscript" => {
                        state.hidden = true;
                        return RawData(match name {
                            "script" => RawKind::ScriptData,
                            "textarea" => RawKind::Rcdata,
                            _ => RawKind::Rawtext,
                        });
                    }
                    "plaintext" => {
                        state.hidden = true;
                        return Plaintext;
                    }
                    "template" => state.templates += 1,
                    "title" => {
                        state.in_title = state.templates == 0 && state.document.title.is_empty();
                        return RawData(RawKind::Rcdata);
                    }
                    _ if state.templates > 0 => {}
                    "head" => state.in_head = true,
                    "body" => state.in_head = false,
                    "a" => {
                        state.link = tag
                            .attrs
                            .iter()
                            .find(|attr| attr.name.local == html5ever::local_name!("href"))
                            .and_then(|attr| state.base.join(attr.value.as_ref()).ok())
                            .filter(super::usable_url);
                    }
                    "br" if state.current.kind == Kind::Preformatted => state.push('\n'),
                    "br" => state.whitespace |= state.started,
                    _ if state.current.kind == Kind::Preformatted => {}
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        state.finish();
                        state.current.kind = Kind::Heading(name.as_bytes()[1] - b'0');
                    }
                    "pre" | "li" => {
                        state.finish();
                        state.current.kind = if name == "pre" {
                            Kind::Preformatted
                        } else {
                            Kind::ListItem
                        };
                    }
                    name if block_boundary(name) => state.finish(),
                    _ => {}
                }
            }
            Token::TagToken(tag) => match tag.name.as_ref() {
                "script" | "style" | "textarea" | "iframe" | "xmp" | "noembed" | "noframes"
                | "noscript" => state.hidden = false,
                "template" => state.templates = state.templates.saturating_sub(1),
                _ if state.templates > 0 => {}
                "title" => state.in_title = false,
                "head" => state.in_head = false,
                "a" => state.link = None,
                "pre" => state.finish(),
                _ if state.current.kind == Kind::Preformatted => {}
                name if block_boundary(name)
                    || matches!(name, "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6") =>
                {
                    state.finish()
                }
                _ => {}
            },
            Token::CharacterTokens(text) if state.templates == 0 && !state.hidden => {
                state.text(&text)
            }
            _ => {}
        }
        Continue
    }
}

fn block_boundary(name: &str) -> bool {
    matches!(
        name,
        "p" | "article"
            | "main"
            | "div"
            | "section"
            | "header"
            | "footer"
            | "nav"
            | "blockquote"
            | "table"
            | "tr"
            | "ul"
            | "ol"
            | "hr"
    )
}

pub(super) fn parse(html: &str, base: &Url) -> Document {
    let tokenizer = Tokenizer::new(
        Sink(RefCell::new(Parser {
            base,
            document: Document::default(),
            current: Block::default(),
            link: None,
            whitespace: false,
            started: false,
            in_head: false,
            in_title: false,
            hidden: false,
            templates: 0,
            bytes: 0,
            parts: 0,
        })),
        Default::default(),
    );
    let input = BufferQueue::default();
    let mut rest = html;
    while !rest.is_empty() && !tokenizer.sink.0.borrow().full() {
        let end = rest.floor_char_boundary(rest.len().min(16 * 1024));
        input.push_back(StrTendril::from_slice(&rest[..end]));
        let _ = tokenizer.feed(&input);
        rest = &rest[end..];
    }
    if rest.is_empty() {
        tokenizer.end();
    }
    let mut parser = tokenizer.sink.0.into_inner();
    parser.finish();
    parser.document.title = parser
        .document
        .title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    parser.document
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_document_structure_and_resolves_link_targets() {
        let base = Url::parse("http://localhost:8123/guide/index.html").unwrap();
        let doc = parse(
            "<head><title>Rex &amp; Rust</title></head><body><main><h1>Guide</h1>\
             <p>Read <a href='../api.json'>the API</a> now.<h2>Code</h2><pre><code>a\n  b</code></pre>\
             <ul><li>First<li>Second</ul><template><p>Hidden</p></template>\
             <script><h1>Hidden</h1></script><p><a href='javascript:false'>Text</a>",
            &base,
        );
        assert_eq!(doc.title, "Rex & Rust");
        let text = |n: usize| {
            doc.blocks[n]
                .parts
                .iter()
                .map(|p| p.text.as_str())
                .collect::<String>()
        };
        assert_eq!(doc.blocks.len(), 7);
        assert_eq!(doc.blocks[0].kind, Kind::Heading(1));
        assert_eq!(text(1), "Read the API now.");
        assert_eq!(
            doc.blocks[1].parts[1].link.as_ref().unwrap().as_str(),
            "http://localhost:8123/api.json"
        );
        assert_eq!(doc.blocks[2].kind, Kind::Heading(2));
        assert_eq!(text(3), "a\n  b");
        assert_eq!(doc.blocks[4].kind, Kind::ListItem);
        assert_eq!(text(5), "Second");
        assert_eq!(text(6), "Text");
        assert!(doc.blocks[6].parts[0].link.is_none());
    }
}
