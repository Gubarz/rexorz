use html5ever::{
    tendril::StrTendril,
    tokenizer::{
        BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, states::RawKind,
    },
};
use std::cell::RefCell;

const SECTIONS: usize = 20;
const CHARACTERS: usize = 24_000;

#[derive(Default)]
struct Excerpt {
    text: String,
    section: Option<&'static str>,
    landmark_depth: usize,
    template_depth: usize,
    hidden: bool,
    separator: bool,
    section_started: bool,
    sections: usize,
    characters: usize,
}

impl Excerpt {
    fn done(&self) -> bool {
        self.characters >= CHARACTERS || self.sections >= SECTIONS && self.section.is_none()
    }

    fn add(&mut self, text: &str) {
        for ch in text.chars() {
            if ch.is_whitespace() {
                self.separator = true;
                continue;
            }
            if self.characters >= CHARACTERS {
                break;
            }
            if !self.section_started {
                if !self.text.is_empty() {
                    if self.characters + 2 >= CHARACTERS {
                        self.characters = CHARACTERS;
                        break;
                    }
                    self.text.push_str("\n\n");
                    self.characters += 2;
                }
                self.section_started = true;
                self.sections += 1;
            } else if self.separator && self.characters + 1 < CHARACTERS {
                self.text.push(' ');
                self.characters += 1;
            }
            self.separator = false;
            self.text.push(ch);
            self.characters += 1;
        }
    }
}

#[derive(Default)]
struct Sink(RefCell<Excerpt>);

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        use TokenSinkResult::{Continue, Plaintext, RawData};
        let mut excerpt = self.0.borrow_mut();
        if excerpt.done() {
            return Continue;
        }
        match token {
            Token::TagToken(tag) if tag.kind == TagKind::StartTag => {
                let tag: &str = tag.name.as_ref();
                if excerpt.template_depth == 0
                    && excerpt.section == Some("p")
                    && matches!(
                        tag,
                        "address"
                            | "article"
                            | "aside"
                            | "blockquote"
                            | "details"
                            | "dialog"
                            | "div"
                            | "dl"
                            | "dt"
                            | "dd"
                            | "fieldset"
                            | "figcaption"
                            | "figure"
                            | "footer"
                            | "form"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                            | "header"
                            | "hgroup"
                            | "hr"
                            | "li"
                            | "listing"
                            | "main"
                            | "menu"
                            | "nav"
                            | "ol"
                            | "plaintext"
                            | "pre"
                            | "search"
                            | "section"
                            | "summary"
                            | "table"
                            | "ul"
                            | "xmp"
                    )
                {
                    excerpt.section = None;
                }
                match tag {
                    "script" | "style" | "textarea" | "iframe" | "xmp" | "noembed" | "noframes"
                    | "noscript" => {
                        excerpt.hidden = true;
                        return RawData(match tag {
                            "script" => RawKind::ScriptData,
                            "textarea" => RawKind::Rcdata,
                            _ => RawKind::Rawtext,
                        });
                    }
                    "plaintext" => {
                        excerpt.hidden = true;
                        return Plaintext;
                    }
                    "title" if excerpt.template_depth != 0 => return RawData(RawKind::Rcdata),
                    "template" => {
                        excerpt.template_depth += 1;
                        return Continue;
                    }
                    _ if excerpt.template_depth != 0 => return Continue,
                    "article" | "main" => excerpt.landmark_depth += 1,
                    "br" => excerpt.separator = true,
                    "title" | "p" | "h1" => {
                        excerpt.section = None;
                        if !excerpt.done() {
                            excerpt.section = match tag {
                                "title" => Some("title"),
                                "p" => Some("p"),
                                "h1" if excerpt.landmark_depth != 0 => Some("h1"),
                                _ => None,
                            };
                        }
                        excerpt.section_started = false;
                        excerpt.separator = false;
                        if tag == "title" {
                            return RawData(RawKind::Rcdata);
                        }
                    }
                    _ => (),
                }
            }
            Token::TagToken(tag) => match tag.name.as_ref() {
                "script" | "style" | "textarea" | "iframe" | "xmp" | "noembed" | "noframes"
                | "noscript" => excerpt.hidden = false,
                "template" => excerpt.template_depth = excerpt.template_depth.saturating_sub(1),
                tag if excerpt.template_depth == 0 => {
                    if matches!(tag, "article" | "main") {
                        excerpt.landmark_depth = excerpt.landmark_depth.saturating_sub(1);
                    }
                    if Some(tag) == excerpt.section
                        || excerpt.section == Some("p")
                            && matches!(tag, "main" | "article" | "div" | "section")
                    {
                        excerpt.section = None;
                    }
                }
                _ => (),
            },
            Token::CharacterTokens(text)
                if excerpt.section.is_some() && !excerpt.hidden && excerpt.template_depth == 0 =>
            {
                excerpt.add(&text)
            }
            _ => (),
        }
        Continue
    }
}

pub(super) fn excerpt(document: &str) -> String {
    const CHUNK: usize = 16 * 1024;
    let tokenizer = Tokenizer::new(Sink::default(), Default::default());
    let input = BufferQueue::default();
    let mut remaining = document;
    while !remaining.is_empty() && !tokenizer.sink.0.borrow().done() {
        let end = remaining.floor_char_boundary(CHUNK.min(remaining.len()));
        input.push_back(StrTendril::from_slice(&remaining[..end]));
        let _ = tokenizer.feed(&input);
        remaining = &remaining[end..];
    }
    if remaining.is_empty() {
        tokenizer.end();
    }
    tokenizer.sink.0.into_inner().text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_visible_headlines_paragraphs_and_entities() {
        let source = "<title>Rex &amp; Rust</title><h1>Ignored</h1><main><h1>Docs</h1>\
            <p>Text <b>with</b> a<br>break. <script>let x = '<p>Ignore</p>';</script></p>\
            <template><p>Hidden</p></template><p>Last paragraph.</p></main>";
        assert_eq!(
            excerpt(source),
            "Rex & Rust\n\nDocs\n\nText with a break.\n\nLast paragraph."
        );
    }

    #[test]
    fn unclosed_paragraphs_end_at_block_boundaries() {
        let source = "<main><div><p>First</div>Ignore<p>Second<h2>Ignore</h2>\
            <p>Third</main>Ignore<section><p>Fourth<hr>Ignore<p>Last";
        assert_eq!(
            excerpt(source),
            "First\n\nSecond\n\nThird\n\nFourth\n\nLast"
        );
    }

    #[test]
    fn skips_raw_text_and_titles_inside_templates() {
        let source = "<template><title></template><p>Ignored</title></template>\
            <p>Visible<iframe><p>Hidden</iframe><noembed></p>Hidden</noembed>\
            <noframes><p>Hidden</noframes><noscript><p>Hidden</noscript>\
            <xmp><p>Hidden</xmp><p>Last<plaintext><p>Hidden";
        assert_eq!(excerpt(source), "Visible\n\nLast");
    }

    #[test]
    fn limits_nonempty_sections_and_unicode_characters() {
        let mut source = "<p> &nbsp; </p>".repeat(SECTIONS + 1);
        source.push_str(&"<p>Visible</p>".repeat(SECTIONS));
        source.push_str("<p>Beyond limit</p>");
        assert_eq!(excerpt(&source), vec!["Visible"; SECTIONS].join("\n\n"));

        let text = "界".repeat(CHARACTERS);
        assert_eq!(excerpt(&format!("<p>{text}界")), text);
    }
}
