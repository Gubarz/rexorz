use http_client::Url;
use std::path::PathBuf;

/// Decode only an explicitly offered file-list format. Plain text on the
/// clipboard may look identical to a local path or file URL.
pub(crate) fn clipboard_files(mime: &str, data: &[u8]) -> Option<Vec<PathBuf>> {
    let text = std::str::from_utf8(data.strip_suffix(b"\0").unwrap_or(data)).ok()?;
    let mut lines = text.lines();
    match mime {
        "text/uri-list" => {}
        "x-special/gnome-copied-files" | "x-special/nautilus-clipboard" => {
            let mut operation = lines.next()?;
            if operation == "x-special/nautilus-clipboard" {
                operation = lines.next()?;
            }
            if !matches!(operation, "copy" | "cut") {
                return None;
            }
        }
        _ => return None,
    }

    let mut paths = Vec::new();
    for line in lines.filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let (scheme, rest) = line.split_once(':')?;
        if !scheme.eq_ignore_ascii_case("file") || !rest.starts_with('/') {
            return None;
        }
        let url = Url::parse(line).ok()?;
        if url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        let path = url.to_file_path().ok()?;
        if path.as_os_str().as_encoded_bytes().contains(&0) {
            return None;
        }
        paths.push(path);
    }
    (!paths.is_empty()).then_some(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_file_lists_in_order() {
        let uris = "# metadata\r\nfile:///tmp/a%20b%23.png\r\nfile://localhost/tmp/two\r\n";
        let expected = vec![PathBuf::from("/tmp/a b#.png"), PathBuf::from("/tmp/two")];
        for (mime, prefix) in [
            ("text/uri-list", ""),
            ("x-special/gnome-copied-files", "copy\n"),
            ("x-special/gnome-copied-files", "cut\r\n"),
            (
                "x-special/nautilus-clipboard",
                "x-special/nautilus-clipboard\ncopy\n",
            ),
        ] {
            assert_eq!(
                clipboard_files(mime, format!("{prefix}{uris}\0").as_bytes()),
                Some(expected.clone())
            );
        }
    }

    #[test]
    fn requires_a_complete_list_of_local_files() {
        assert!(clipboard_files("text/plain", b"file:///tmp/photo.png").is_none());
        assert!(clipboard_files("x-special/gnome-copied-files", b"file:///tmp/a").is_none());
        for invalid in [
            "",
            "/tmp/b",
            "file:relative",
            "file://other/tmp/b",
            "file:///tmp/%00",
            "https://example.com/b",
        ] {
            assert!(clipboard_files("text/uri-list", invalid.as_bytes()).is_none());
        }
        assert!(
            clipboard_files("text/uri-list", b"file:///tmp/a\nhttps://example.com/b").is_none()
        );
    }
}
