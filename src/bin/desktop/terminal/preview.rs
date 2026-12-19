//! Read-only file and web previews for links on the visible terminal screen.
use crate::{
    config::preferences::Preferences, settings::options::desktop::LINKS,
    workspace::forward_link::ForwardLink, workspace::forwards::Forwards,
};
use anyhow::{Context as _, Result, ensure};
use gpui::{
    App, AppContext, Bounds, Context, Entity, FocusHandle, Image, ImageFormat, KeyDownEvent,
    PromptLevel, ScrollHandle, TitlebarOptions, Window, WindowBounds, WindowOptions, div, img,
    prelude::*, px, rgb, size,
};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use url::Url;
mod tokens;
pub(crate) use tokens::{links_at, screen_tokens};

#[cfg_attr(not(target_os = "linux"), path = "preview/file_link_portable.rs")]
mod file_link;
mod html;
mod media;

const PREVIEW_LIMIT: u64 = 8 * 1024 * 1024;

pub(crate) fn token(word: &str) -> Option<&str> {
    let word = word.trim_matches(|c| matches!(c, '"' | '\'' | '<' | '>' | '`' | '[' | ']'));
    let word = word.trim_end_matches([',', ';', '.']);
    let word = if word.starts_with('(') && word.ends_with(')') {
        &word[1..word.len() - 1]
    } else {
        word
    };
    if word.is_empty() || word.chars().any(char::is_control) {
        return None;
    }
    let path = word.starts_with('/')
        || word.starts_with("./")
        || word.starts_with("../")
        || word.starts_with("~/");
    (path
        || word.split_once(':').is_some_and(|(scheme, tail)| {
            !tail.is_empty()
                && (tail.starts_with("//") || scheme == "mailto")
                && Url::parse(word).is_ok()
        }))
    .then_some(word)
}

fn url(text: &str) -> Option<Url> {
    let (scheme, tail) = text.split_once(':')?;
    if scheme.len() == 1 && tail.starts_with(['/', '\\'])
        || !tail.starts_with("//")
            && (tokens::file_position(text).1.is_some() || scheme.contains('.'))
    {
        return None;
    }
    Url::parse(text).ok()
}

pub(crate) fn is_file_link(link: &str) -> bool {
    Path::new(link).is_absolute() || url(link).is_none_or(|url| url.scheme() == "file")
}

fn file_url_operand(url: &Url, local: bool) -> Result<String> {
    ensure!(url.scheme() == "file", "Expected a file URL");
    let path = if local || url.host().is_some() {
        url.to_file_path()
            .map_err(|_| anyhow::anyhow!("File URL refers to another host"))?
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Invalid file path"))?
    } else {
        // list_dir understands /C:/... on Windows. The terminal host interprets
        // the path, even when the desktop uses different filesystem conventions.
        percent_encoding::percent_decode_str(url.path())
            .decode_utf8()?
            .into_owned()
    };
    ensure!(
        !path.is_empty() && !path.chars().any(char::is_control),
        "Invalid terminal file path"
    );
    Ok(path)
}

fn file_operand(link: &str, local: bool) -> Result<(String, Option<u32>)> {
    if let Some(url) = url(link).filter(|url| url.scheme() == "file") {
        let line = url.fragment().and_then(|value| value.parse().ok());
        return Ok((file_url_operand(&url, local)?, line));
    }
    let (path, line) = tokens::file_position(link);
    ensure!(
        !path.is_empty() && !path.chars().any(char::is_control),
        "Invalid terminal file path"
    );
    Ok((path.to_owned(), line))
}

fn sensitive_name(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "app"
                    | "appimage"
                    | "apk"
                    | "bat"
                    | "cmd"
                    | "com"
                    | "deb"
                    | "desktop"
                    | "chm"
                    | "cpl"
                    | "dll"
                    | "dmg"
                    | "exe"
                    | "flatpak"
                    | "flatpakref"
                    | "hta"
                    | "jar"
                    | "js"
                    | "lnk"
                    | "mobileconfig"
                    | "msi"
                    | "msc"
                    | "msix"
                    | "msp"
                    | "pif"
                    | "pkg"
                    | "ps1"
                    | "py"
                    | "reg"
                    | "rpm"
                    | "scr"
                    | "sh"
                    | "snap"
                    | "url"
                    | "vbs"
                    | "webloc"
                    | "wsf"
                    | "xpi"
                    | "zsh"
            )
        })
}

fn sensitive_header(header: &[u8]) -> bool {
    [
        &b"#!"[..],
        b"\x7fELF",
        b"MZ",
        b"\xca\xfe\xba\xbe",
        b"\xcf\xfa\xed\xfe",
        b"\xfe\xed\xfa\xcf",
        b"\xed\xab\xee\xdb",
    ]
    .iter()
    .any(|magic| header.starts_with(magic))
}

pub(crate) fn open_link(uri: &str, window: &mut Window, cx: &mut App) {
    let Ok(url) = Url::parse(uri) else { return };
    match url.scheme() {
        "http" | "https" => cx.open_url(url.as_str()),
        // Keep file handling scoped to the selected Rex host via Quick Look.
        "file" | "data" | "javascript" | "blob" => (),
        _ => match cx.global::<Preferences>().text(LINKS) {
            "always" => cx.open_url(url.as_str()),
            "ask" => {
                let answer = window.prompt(
                    PromptLevel::Info,
                    "Open this link in another app?",
                    Some(url.as_str()),
                    &["Cancel", "Open"],
                    cx,
                );
                cx.spawn(async move |cx| {
                    if answer.await == Ok(1) {
                        let _ = cx.update(|cx| cx.open_url(url.as_str()));
                    }
                })
                .detach();
            }
            _ => (),
        },
    }
}

pub(crate) fn open_workspace_link(
    uri: &str,
    remote: Option<&Entity<Forwards>>,
    session: Option<&str>,
    block: &str,
    read_only: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let Some((forwards, link)) = remote.zip(ForwardLink::parse(uri)) else {
        open_link(uri, window, cx);
        return;
    };
    if let Some(session) = session
        && !read_only
    {
        forwards.update(cx, |forwards, cx| {
            forwards.open_link(session.to_owned(), block.to_owned(), link, window, cx);
        });
        return;
    }
    let reason = if read_only {
        "Open the session in a writable window to forward this port."
    } else {
        "Wait for the terminal to connect, then click the link again."
    };
    drop(window.prompt(
        PromptLevel::Info,
        "Port forwarding unavailable",
        Some(reason),
        &["OK"],
        cx,
    ));
}

#[derive(Clone)]
pub(crate) struct Source {
    pub socket: PathBuf,
    pub session: String,
    pub block: String,
    pub host: String,
    pub local: bool,
    pub read_only: bool,
}

enum Content {
    Text(String),
    Image(Arc<Image>),
    Link(String),
    Directory(rex_api::files::Directory),
    Empty,
    Loading,
    Error(String),
}

fn web(url: &Url, source: &Source) -> Result<Content> {
    // Reading a remote web preview needs a listener only until the bytes are
    // loaded. Browsers use the workspace registry so their listener survives
    // closing Quick Look.
    let forward = if !source.local
        && let Some(link) = ForwardLink::parse(url.as_str())
    {
        ensure!(
            !source.read_only,
            "Open the session in a writable window to preview a remote port."
        );
        Some(crate::workspace::forwards::open_listener(
            &source.socket,
            &source.session,
            &link.target,
            Some(url),
            crate::workspace::forwards::LocalBind::Port(Some(0)),
        )?)
    } else {
        None
    };
    let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(12)));
    let config = if forward.is_some() {
        config.proxy(None).max_redirects(0)
    } else {
        config.max_redirects(4)
    };
    let agent = ureq::Agent::new_with_config(config.build());
    let mut address = url.clone();
    let mut redirects = 0;
    let mut response = loop {
        let Some((forward, _ipv6_guard)) = &forward else {
            break agent.get(address.as_str()).call()?;
        };
        let link =
            ForwardLink::parse(address.as_str()).context("Expected a remote loopback address")?;
        let response = agent.get(&link.local_url(&forward.url)?).call()?;
        if !response.status().is_redirection() {
            break response;
        }
        let location = response
            .headers()
            .get("location")
            .context("Missing redirect location")?;
        address = address.join(location.to_str()?)?;
        if address.origin() != url.origin() {
            return Ok(Content::Link(address.into()));
        }
        redirects += 1;
        ensure!(redirects <= 4, "Too many preview redirects");
    };
    let mime = response
        .headers()
        .get("Content-Type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = response
        .body_mut()
        .with_config()
        .limit(PREVIEW_LIMIT)
        .read_to_vec()?;
    if mime.contains("html") {
        let text = html::excerpt(&String::from_utf8_lossy(&bytes));
        return Ok(if text.is_empty() {
            Content::Link(url.to_string())
        } else {
            Content::Text(text)
        });
    }
    content(bytes)
}

fn content(bytes: Vec<u8>) -> Result<Content> {
    if let Some(thumbnail) = media::thumbnail(&bytes) {
        return thumbnail;
    }
    let format = image::guess_format(&bytes)
        .ok()
        .and_then(|format| ImageFormat::from_mime_type(format.to_mime_type()));
    if let Some(format) = format {
        return Ok(Content::Image(Arc::new(Image::from_bytes(format, bytes))));
    }
    if !bytes.contains(&0)
        && let Ok(text) = std::str::from_utf8(&bytes)
    {
        return Ok(Content::Text(text.chars().take(24000).collect()));
    }
    Ok(Content::Text(format!(
        "Binary file · {} bytes\n\n{}",
        bytes.len(),
        bytes
            .iter()
            .take(256)
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .chunks(16)
            .map(|line| line.join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    )))
}

fn file_content(path: &Path, line: Option<u32>) -> Result<Content> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    #[cfg(windows)]
    ensure!(path.metadata()?.is_file(), "Choose a regular file");
    let file = options.open(path)?;
    ensure!(file.metadata()?.is_file(), "Choose a regular file");
    let mut bytes = Vec::new();
    file.take(PREVIEW_LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(
        (bytes.len() as u64) <= PREVIEW_LIMIT,
        "File is too large for the inline preview"
    );
    if let Some(line) = line.filter(|line| *line > 0)
        && let Ok(text) = std::str::from_utf8(&bytes)
        && !text.contains('\0')
    {
        let from = line.saturating_sub(4) as usize;
        let rendered = text
            .lines()
            .enumerate()
            .skip(from)
            .map(|(index, text)| {
                let number = index + 1;
                let marker = if number == line as usize { "▶" } else { " " };
                format!("{marker} {number:>5}  {text}\n")
            })
            .scan(24000usize, |remaining, row| {
                let limit = *remaining;
                *remaining = remaining.saturating_sub(row.len());
                (limit > 0).then(|| row.chars().take(limit).collect::<String>())
            })
            .collect::<String>();
        if !rendered.is_empty() {
            return Ok(Content::Text(rendered));
        }
    }
    content(bytes)
}

fn load(source: &Source, items: &[String]) -> Result<Content> {
    let item = &items[0];
    if !is_file_link(item)
        && let Some(url) = url(item)
    {
        match url.scheme() {
            "https" => return web(&url, source),
            "http" if source.local || ForwardLink::parse(item).is_some() => {
                return web(&url, source);
            }
            _ => return Ok(Content::Link(url.to_string())),
        }
    }
    file_link::read(source, items)
}

pub(crate) use file_link::{open as open_file_link, open_requested_file};

pub(crate) fn show_file_error(error: &anyhow::Error, window: &mut Window, cx: &mut App) {
    drop(window.prompt(
        gpui::PromptLevel::Warning,
        "Could not open terminal file",
        Some(&format!("{error:#}")),
        &["OK"],
        cx,
    ));
}

pub(crate) fn open(
    source: Source,
    items: Vec<String>,
    selected: usize,
    forwards: Option<Entity<Forwards>>,
    cx: &mut App,
) -> Result<()> {
    open_with_pointer(source, items, selected, Vec::new(), forwards, cx)
}

pub(crate) fn open_with_pointer(
    source: Source,
    items: Vec<String>,
    selected: usize,
    alternates: Vec<String>,
    forwards: Option<Entity<Forwards>>,
    cx: &mut App,
) -> Result<()> {
    let options = WindowOptions {
        app_id: Some("rexorz".into()),
        titlebar: Some(TitlebarOptions {
            title: Some("Quick Look".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(720.), px(500.)),
            cx,
        ))),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        window.set_window_title("Quick Look");
        cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            let mut view = Preview {
                source: Arc::new(source),
                forwards,
                items,
                selected: 0,
                alternates,
                content: Content::Empty,
                focus,
                scroll: ScrollHandle::new(),
                revision: 0,
            };
            view.select(selected, cx);
            view
        })
    })?;
    Ok(())
}

struct Preview {
    source: Arc<Source>,
    forwards: Option<Entity<Forwards>>,
    items: Vec<String>,
    selected: usize,
    alternates: Vec<String>,
    content: Content,
    focus: FocusHandle,
    scroll: ScrollHandle,
    revision: u64,
}
impl Preview {
    fn selected_file(&self) -> Option<&String> {
        self.items.get(self.selected).filter(|item| {
            is_file_link(item)
                && !matches!(self.content, Content::Directory(_) if !self.source.local)
        })
    }

    fn open_selected_file(&self, window: &mut Window, cx: &mut App) {
        if let Some(file) = self.selected_file() {
            open_file_link(
                (*self.source).clone(),
                std::slice::from_ref(file),
                self.forwards.clone(),
                window,
                cx,
            );
        }
    }

    fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(i).cloned() else {
            return;
        };
        let mut items = vec![item];
        items.append(&mut self.alternates);
        self.selected = i;
        self.content = Content::Loading;
        self.scroll = ScrollHandle::new();
        self.revision += 1;
        let revision = self.revision;
        let source = self.source.clone();
        let task = cx.background_spawn(async move { load(&source, &items) });
        cx.spawn(async move |view, cx| {
            let value = task.await;
            let _ = view.update(cx, |view, cx| {
                if view.revision == revision {
                    view.content = value.unwrap_or_else(|e| Content::Error(format!("{e:#}")));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}
impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = cx
            .global::<Preferences>()
            .appearance
            .is_dark(window.appearance());
        let mut control = div().flex().items_center().gap_3().p_3();
        if !self.items.is_empty() {
            for (label, at) in [
                ("‹", self.selected.checked_sub(1)),
                (
                    "›",
                    (self.selected + 1 < self.items.len()).then_some(self.selected + 1),
                ),
            ] {
                if let Some(i) = at {
                    control = control.child(
                        div()
                            .id(label)
                            .cursor_pointer()
                            .child(label)
                            .on_click(cx.listener(move |v, _, _, cx| v.select(i, cx))),
                    );
                }
            }
            control = control.child(format!(
                "{} / {}   {}",
                self.selected + 1,
                self.items.len(),
                self.items[self.selected]
            ));
            if self.selected_file().is_some() {
                control = control.child(
                    div()
                        .id("open-preview-file")
                        .ml_auto()
                        .cursor_pointer()
                        .child("Open")
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_selected_file(window, cx);
                        })),
                );
            }
        }
        let body = match &self.content {
            Content::Empty => div().child("Nothing to preview in the visible terminal."),
            Content::Loading => div().child("Loading preview…"),
            Content::Error(message) | Content::Text(message) => div().child(message.clone()),
            Content::Directory(directory) => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(directory.path.clone())
                .children(directory.entries.iter().enumerate().map(|(index, entry)| {
                    let path = entry.path.clone();
                    div()
                        .id(("preview-directory-entry", index))
                        .cursor_pointer()
                        .child(if entry.directory {
                            format!("{}/", entry.name)
                        } else {
                            entry.name.clone()
                        })
                        .on_click(cx.listener(move |preview, _, _, cx| {
                            preview.items.insert(preview.selected + 1, path.clone());
                            preview.select(preview.selected + 1, cx);
                        }))
                }))
                .children(
                    directory
                        .truncated
                        .then_some("More entries are available on the host."),
                ),
            Content::Image(image) => div().size_full().child(
                img(image.clone())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain),
            ),
            Content::Link(url) => {
                let url = url.clone();
                div().child(url.clone()).child(
                    div()
                        .id("open-url")
                        .cursor_pointer()
                        .child("Open Link")
                        .on_click(cx.listener(move |view, _, window, cx| {
                            open_workspace_link(
                                &url,
                                view.forwards.as_ref(),
                                Some(&view.source.session),
                                &view.source.block,
                                view.source.read_only,
                                window,
                                cx,
                            );
                        })),
                )
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(
                |v, e: &KeyDownEvent, w, cx| match e.keystroke.key.as_str() {
                    "escape" => w.remove_window(),
                    "enter" => v.open_selected_file(w, cx),
                    "left" if v.selected > 0 => v.select(v.selected - 1, cx),
                    "right" if v.selected + 1 < v.items.len() => v.select(v.selected + 1, cx),
                    _ => (),
                },
            ))
            .bg(rgb(if dark { 0x202124 } else { 0xf7f7f7 }))
            .text_color(rgb(if dark { 0xffffff } else { 0x222222 }))
            .child(control)
            .child(
                div()
                    .id("preview-body")
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_file_urls_send_decoded_paths_to_the_terminal_host() -> Result<()> {
        for (link, path) in [
            (
                "file:///C:/Users/Rex/report%20draft.pdf",
                "/C:/Users/Rex/report draft.pdf",
            ),
            ("file:///home/rex/a%2520b%23c:23", "/home/rex/a%20b#c:23"),
        ] {
            assert_eq!(file_url_operand(&Url::parse(link)?, false)?, path);
            assert_eq!(
                file_operand(&format!("{link}#42"), false)?,
                (path.into(), Some(42))
            );
        }
        assert!(file_operand("file:///a%00b", false).is_err());
        assert!(file_operand("file:///a%FFb", false).is_err());
        assert_eq!(
            file_operand("src/main.rs:42", false)?,
            ("src/main.rs".into(), Some(42))
        );
        Ok(())
    }

    #[test]
    fn recognizes_visible_links_and_quoted_paths() {
        for s in [
            "https://example.org",
            "./source.rs",
            "ssh://host",
            "file:///tmp/note",
        ] {
            assert_eq!(token(s), Some(s));
        }
        assert_eq!(
            token("(https://example.org/page)"),
            Some("https://example.org/page")
        );
        assert!(token("grep").is_none());
    }
}
