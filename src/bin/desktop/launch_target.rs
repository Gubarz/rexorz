use anyhow::{Context as _, Result, bail, ensure};
use rex_api::workspace::{LayoutAction, WorkspaceState};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use url::Url;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) enum Target {
    Folder(PathBuf),
    Session(SessionLink),
    Pair(String),
    Tab(String),
    Settings(String),
    Setup,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub(crate) struct SessionLink {
    pub session: String,
    pub saved_host: Option<String>,
    pub instance: Option<String>,
    pub window: Option<String>,
    pub block: Option<String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":._-".contains(&b))
}

impl SessionLink {
    pub(crate) fn url(&self) -> Result<Url> {
        let mut url = Url::parse("rex://session")?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("Session URL cannot contain path segments"))?
            .push(&self.session);
        for (key, value) in [
            ("saved_host_id", &self.saved_host),
            ("instance_id", &self.instance),
            ("window_id", &self.window),
            ("block_id", &self.block),
        ] {
            if let Some(value) = value {
                url.query_pairs_mut().append_pair(key, value);
            }
        }
        Ok(url)
    }

    fn parse(session: String, url: &Url) -> Result<Self> {
        let mut link = Self {
            session,
            saved_host: None,
            instance: None,
            window: None,
            block: None,
        };
        for (key, value) in url.query_pairs() {
            let field = match key.as_ref() {
                "saved_host_id" => &mut link.saved_host,
                "instance_id" => &mut link.instance,
                "window_id" => &mut link.window,
                "block_id" => &mut link.block,
                _ => continue,
            };
            ensure!(
                field.is_none() && valid_id(&value),
                "Invalid {key} in session link"
            );
            *field = Some(value.into_owned());
        }
        ensure!(
            link.saved_host.is_none() || link.instance.is_some(),
            "A saved host link requires a server instance"
        );
        Ok(link)
    }
}

impl Target {
    pub fn parse(value: &str) -> Result<Self> {
        if !value.starts_with("rex://") {
            let path = if value.starts_with("file://") {
                Url::parse(value)?
                    .to_file_path()
                    .map_err(|()| anyhow::anyhow!("Expected a local directory"))?
            } else {
                Path::new(value).to_owned()
            };
            let folder = path
                .canonicalize()
                .with_context(|| format!("Open {}", path.display()))?;
            ensure!(folder.is_dir(), "{} is not a directory", folder.display());
            return Ok(Self::Folder(folder));
        }
        let url = Url::parse(value)?;
        let path = url.path().trim_matches('/');
        let id = || -> Result<String> {
            let path = percent_encoding::percent_decode_str(path).decode_utf8()?;
            ensure!(valid_id(&path), "Invalid Rex resource ID");
            Ok(path.into_owned())
        };
        match url.host_str() {
            Some("pair") => {
                ensure!(
                    value.starts_with("rex://pair?")
                        && url.fragment().is_none()
                        && url
                            .query_pairs()
                            .any(|(key, value)| key == "t" && !value.is_empty()),
                    "Invalid Rex pairing link"
                );
                Ok(Self::Pair(value.to_owned()))
            }
            Some("setup") if path.is_empty() => Ok(Self::Setup),
            Some("session") => Ok(Self::Session(SessionLink::parse(id()?, &url)?)),
            Some("tab") => Ok(Self::Tab(id()?)),
            Some("settings") => {
                ensure!(
                    path.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/_-".contains(&b)),
                    "Invalid settings link"
                );
                Ok(Self::Settings(path.replace('-', "_").replace('/', ".")))
            }
            _ => bail!("Unknown Rex link: {value}"),
        }
    }
    pub(crate) fn navigation(&self, state: &WorkspaceState) -> Option<LayoutAction> {
        let (session, window, block) = match self {
            Self::Session(link) => {
                if link.instance.is_some() && link.instance != state.server.instance_id {
                    return None;
                }
                let session = state
                    .sessions
                    .iter()
                    .find(|s| s.session_id == link.session)?;
                let window = if link.window.is_some() || link.block.is_some() {
                    let view = state.session_view(&session.session_id)?;
                    Some(
                        view.windows
                            .iter()
                            .find(|w| {
                                link.window.as_ref().is_none_or(|id| *id == w.window_id)
                                    && link.block.as_ref().is_none_or(|id| {
                                        w.layers
                                            .iter()
                                            .flat_map(|l| &l.blocks)
                                            .any(|b| *id == b.block_id)
                                    })
                            })?
                            .window_id
                            .clone(),
                    )
                } else {
                    None
                };
                (session.session_id.clone(), window, link.block.clone())
            }
            Self::Tab(id) => {
                let session = state.sessions.iter().find(|s| {
                    state
                        .session_view(&s.session_id)
                        .is_some_and(|v| v.windows.iter().any(|w| w.window_id == *id))
                })?;
                (session.session_id.clone(), Some(id.clone()), None)
            }
            _ => return None,
        };
        Some(LayoutAction::Navigate {
            session,
            window,
            block,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pairing_links_preserve_the_invitation_and_require_a_token() {
        let link = "rex://pair?a=relay&n=Studio&t=abc%2B123";
        assert!(matches!(Target::parse(link), Ok(Target::Pair(raw)) if raw == link));
        for bad in ["rex://pair", "rex://pair?t=", "rex://pair/path?t=secret"] {
            assert!(
                !Target::parse(bad)
                    .unwrap_err()
                    .to_string()
                    .contains("secret")
            );
        }
    }

    #[test]
    fn saved_host_links_require_an_instance_and_never_accept_addresses() -> Result<()> {
        for query in [
            "saved_host_id=host:abc",
            "instance_id=i&saved_host_id=ssh://host",
            "instance_id=i&saved_host_id=a&saved_host_id=b",
        ] {
            assert!(Target::parse(&format!("rex://session/s?{query}")).is_err());
        }
        let Target::Session(link) =
            Target::parse("rex://session/s?instance_id=i&saved_host_id=host:abc")?
        else {
            unreachable!()
        };
        assert_eq!(link.saved_host.as_deref(), Some("host:abc"));
        assert!(
            matches!(Target::parse(link.url()?.as_str())?,Target::Session(parsed) if parsed==link)
        );
        Ok(())
    }

    #[test]
    fn native_session_link_round_trip_keeps_instance_window_and_block() -> Result<()> {
        let Target::Session(link) = Target::parse(
            "rex://session/session%3Aabc?instance_id=server-1&window_id=window%3Aone&block_id=block%3Apane",
        )?
        else {
            unreachable!()
        };
        let url = link.url()?;
        assert_eq!(url.host_str(), Some("session"));
        assert!(matches!(Target::parse(url.as_str())?, Target::Session(parsed) if parsed==link));
        let mut state = WorkspaceState::default();
        state.sessions.push(serde_json::from_value(
            serde_json::json!({"session_id":"session:abc","label":"fixture"}),
        )?);
        state.view = Some(serde_json::from_value(serde_json::json!({
            "session_id":"session:abc","revision":1,"windows":[
                {"window_id":"window:one","layers":[{"layer_id":"layer:one","kind":"tiled","bounds":[0,0,1,1],"blocks":[{"block_id":"block:pane","creator_name":"com.superlogical.terminal"}]}]}]
        }))?);
        state.server.instance_id = Some("other".into());
        let target = Target::Session(link.clone());
        assert!(target.navigation(&state).is_none());
        state.server.instance_id = link.instance.clone();
        assert!(
            matches!(target.navigation(&state),Some(LayoutAction::Navigate{window:Some(w),block:Some(b),..}) if w=="window:one" && b=="block:pane")
        );
        let wrong_window = Target::Session(SessionLink {
            window: Some("window:other".into()),
            ..link
        });
        assert!(wrong_window.navigation(&state).is_none());
        assert!(Target::parse("rex://session/s?window_id=w&window_id=another").is_err());
        Ok(())
    }
    #[test]
    fn parses_local_and_desktop_targets() -> Result<()> {
        assert!(
            matches!(Target::parse("rex://session/s1")?, Target::Session(s) if s.session == "s1")
        );
        assert!(
            matches!(Target::parse("rex://settings/terminal/cursor")?, Target::Settings(s) if s == "terminal.cursor")
        );
        assert!(
            matches!(Target::parse("rex://tab/window:abc")?, Target::Tab(id) if id == "window:abc")
        );
        assert!(
            matches!(Target::parse("rex://session/session%3Aabc")?, Target::Session(s) if s.session == "session:abc")
        );
        assert!(Target::parse("rex://session/a%2Fb").is_err());
        assert!(matches!(Target::parse("rex://setup")?, Target::Setup));
        assert!(Target::parse("rex://tab/").is_err());
        let dir = tempfile::tempdir()?;
        let uri = Url::from_directory_path(dir.path()).unwrap();
        assert!(matches!(Target::parse(uri.as_str())?, Target::Folder(p) if p == dir.path()));
        Ok(())
    }
}
