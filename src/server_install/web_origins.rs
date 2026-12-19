use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs::File,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use url::Url;

pub type Lists = BTreeMap<PathBuf, Vec<String>>;

pub fn file() -> Result<PathBuf> {
    Ok(rex_api::server_executable::root()
        .context("Cannot locate the Rexorz data directory")?
        .with_file_name("web-client-origins.json"))
}

pub fn read(socket: &Path) -> Result<Option<Vec<String>>> {
    match File::open(file()?) {
        Ok(file) => Ok(serde_json::from_reader::<_, Lists>(file)?.remove(socket)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn parse(text: &str) -> Result<Vec<String>> {
    let mut origins = Vec::new();
    for value in text.split([',', ' ', '\n']).filter(|s| !s.is_empty()) {
        let url = Url::parse(value).context("Enter complete HTTP or HTTPS origins")?;
        ensure!(
            matches!(url.scheme(), "https" | "http")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none()
                && !value.contains(['*', '?', '\\']),
            "Enter an exact HTTP or HTTPS origin, including its port if needed"
        );
        let origin = url.origin().ascii_serialization();
        if !origins.contains(&origin) {
            origins.push(origin);
        }
    }
    Ok(origins)
}

pub(crate) fn args(origins: &[String]) -> impl Iterator<Item = &str> {
    origins
        .iter()
        .flat_map(|s| ["--websocket-origin-pattern", s.as_str()])
}

#[cfg(test)]
mod tests {
    #[test]
    fn origins_are_exact_deduplicated_and_removable() -> anyhow::Result<()> {
        assert!(super::parse("")?.is_empty());
        let list =
            super::parse("https://EXAMPLE.com:443/,https://example.com http://localhost:1234")?;
        assert_eq!(list, ["https://example.com", "http://localhost:1234"]);
        assert_eq!(super::args(&list).count(), 4);
        for rejected in [
            "https://a/b",
            "https://*.example.com",
            "https://user@example.com",
            "file:///tmp",
        ] {
            assert!(super::parse(rejected).is_err());
        }
        Ok(())
    }
}
