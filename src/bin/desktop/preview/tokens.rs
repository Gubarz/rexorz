use std::{borrow::Cow, ops::Range, path::Path};

pub(crate) fn file_position(path: &str) -> (&str, Option<u32>) {
    let Some((head, number)) = path.rsplit_once(':') else {
        return (path, None);
    };
    let Ok(number) = number.parse::<u32>() else {
        return (path, None);
    };
    if let Some((file, line)) = head.rsplit_once(':')
        && let Ok(line) = line.parse::<u32>()
    {
        return (file, Some(line));
    }
    (head, Some(number))
}

fn trim_punctuation(word: &str) -> &str {
    let word = word.trim_matches(['"', '\'', '<', '>', '`', '[', ']', '(', ')']);
    let word = word.trim_end_matches([',', ';']);
    if word.ends_with("/.") || word.ends_with("/..") || matches!(word, "." | "..") {
        word
    } else {
        word.trim_end_matches('.')
    }
}

pub(crate) fn screen_token(word: &str) -> Option<&str> {
    let word = trim_punctuation(word);
    let (name, line) = file_position(word);
    if name.is_empty() || name.chars().any(char::is_control) || name.starts_with('-') {
        return None;
    }
    if super::token(word).is_some() || name.contains(['/', '\\']) || matches!(name, "." | "..") {
        return Some(word);
    }
    let path = Path::new(name);
    let file = path.file_name()?.to_str()?;
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let common_name = matches!(
        file,
        "README" | "LICENSE" | "Makefile" | "Dockerfile" | "COPYING" | "CHANGELOG"
    );
    let has_extension = !extension.is_empty()
        && extension.len() <= 16
        && extension.chars().all(char::is_alphanumeric)
        && extension.chars().any(char::is_alphabetic);
    (common_name || has_extension || line.is_some() && !file.contains(char::is_whitespace))
        .then_some(word)
}

struct Word<'a> {
    span: Range<usize>,
    text: Cow<'a, str>,
    literal: bool,
}

fn words(line: &str) -> Vec<Word<'_>> {
    let mut words = Vec::new();
    let mut start = None;
    let mut quote = None;
    let mut escaped = false;
    for (at, c) in line.char_indices().chain([(line.len(), ' ')]) {
        if at == line.len() || c.is_whitespace() && quote.is_none() && !escaped {
            if let Some(from) = start.take() {
                let raw = &line[from..at];
                let mut text = Cow::Borrowed(raw);
                if (raw.contains(['"', '\'']) || raw.contains("\\ "))
                    && let Some(mut parts) = shlex::split(raw)
                    && parts.len() == 1
                {
                    text = Cow::Owned(parts.remove(0));
                }
                let literal = text != raw;
                words.push(Word {
                    span: from..at,
                    text,
                    literal,
                });
            }
            continue;
        }
        let from = *start.get_or_insert(at);
        if escaped {
            escaped = false;
        } else if quote == Some(c) {
            quote = None;
        } else if c == '\\' && quote != Some('\'') {
            escaped = true;
        } else if matches!(c, '"' | '\'')
            && quote.is_none()
            && (from == at || line[at + 1..].contains(c))
        {
            quote = Some(c);
        }
    }
    words
}

fn group_link<'a>(line: &'a str, words: &[Word<'a>]) -> Option<&'a str> {
    let [first, .., last] = words else {
        return None;
    };
    if words.iter().any(|word| {
        word.literal
            || word.text.starts_with('-')
            || super::url(&word.text).is_some()
            || word.text.ends_with([':', ';', ','])
            || word.text.contains(['=', '|', '>', '<', '[', ']', '(', ')'])
    }) {
        return None;
    }
    let value = &line[first.span.start..last.span.end];
    if first.text.contains('/')
        || matches!(first.text.as_ref(), "." | "..")
        || screen_token(&first.text).is_none() && screen_token(&last.text).is_some()
    {
        screen_token(value)
    } else {
        None
    }
}

fn spans(line: &str) -> Vec<(Range<usize>, String)> {
    let words = words(line);
    let mut groups = Vec::new();
    let mut start = 0;
    for end in 1..=words.len() {
        let prev = &words[end - 1];
        let previous_has_leaf = !prev.text.contains(['/', '\\'])
            || Path::new(file_position(&prev.text).0).extension().is_some()
            || prev.text.ends_with("/.")
            || prev.text.ends_with("/..");
        let Some(next) = words.get(end) else {
            if let Some(link) = group_link(line, &words[start..end]) {
                groups.push((words[start].span.start..prev.span.end, link.to_owned()));
            }
            break;
        };
        if prev.literal
            || next.literal
            || prev.text.ends_with([':', ';', ','])
            || super::url(&prev.text).is_some()
            || super::url(&next.text).is_some()
            || next.text.starts_with(['/', '~', '-'])
            || next.text.starts_with("./")
            || next.text.starts_with("../")
            || (screen_token(&prev.text).is_some()
                && screen_token(&next.text).is_some()
                && previous_has_leaf)
            || &line[prev.span.end..next.span.start] != " "
        {
            if let Some(link) = group_link(line, &words[start..end]) {
                groups.push((words[start].span.start..prev.span.end, link.to_owned()));
            }
            start = end;
        }
    }
    groups.extend(words.iter().filter_map(|word| {
        screen_token(&word.text).map(|link| (word.span.clone(), link.to_owned()))
    }));
    groups
}

pub(crate) fn screen_tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    text.lines().flat_map(spans).map(|(_, link)| link)
}

pub(crate) fn links_at(line: &str, byte: usize) -> Vec<String> {
    spans(line)
        .into_iter()
        .filter_map(|(span, link)| span.contains(&byte).then_some(link))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_quoted_and_escaped_paths_and_recognizes_relative_filenames() {
        let screen = r#"ls '/tmp/meeting notes.txt' "cat photo.jpg" ./space\ and\ more 'someone'\''s notes.md'
README.md src/tests Makefile 12.4.0 git
# cat next.txt
https://example.com/notes?q=1"#;
        for token in [
            "/tmp/meeting notes.txt",
            "cat photo.jpg",
            "./space and more",
            "someone's notes.md",
            "README.md",
            "src/tests",
            "Makefile",
            "next.txt",
            "https://example.com/notes?q=1",
        ] {
            assert!(screen_tokens(screen).any(|item| item == token), "{token}");
        }
    }

    #[test]
    fn chooses_the_path_across_unquoted_spaces_at_any_pointer_cell() {
        let line = "error: /tmp/éxample folder.rs:34:2";
        for word in ["/tmp/", " folder", "rs:34"] {
            assert_eq!(
                links_at(line, line.find(word).unwrap()).first().unwrap(),
                "/tmp/éxample folder.rs:34:2"
            );
        }
        assert_eq!(
            file_position("some/file.rs:34:2"),
            ("some/file.rs", Some(34))
        );
        assert_eq!(file_position("/tmp/a:b"), ("/tmp/a:b", None));
        assert_eq!(links_at("Project notes.md", 8)[0], "Project notes.md");
        assert_eq!(links_at("x  first.txt  second.txt", 14)[0], "second.txt");
    }

    #[test]
    fn preserves_terminal_dot_components() {
        for path in [".", "..", "../../..", "/a/b/.", "./a/.."] {
            assert_eq!(screen_token(path), Some(path));
        }
        assert_eq!(screen_token("README.md."), Some("README.md"));
        assert_eq!(screen_token("1.2.3"), None);
    }
}
