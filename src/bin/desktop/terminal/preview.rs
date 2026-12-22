//! Read-only file and web previews for links on the visible terminal screen.
use crate::{
    auxiliary,
    config::preferences::{Change, Preferences},
    settings::{Colors, list_action_button},
    workspace::forward_link::ForwardLink,
    workspace::forwards::Forwards,
    workspace::workspace_ui::{hint, line_icon, window_resize_handles},
};
use anyhow::{Context as _, Result, ensure};
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, FontWeight, Image, ImageFormat, KeyDownEvent,
    PromptLevel, ScrollHandle, TitlebarOptions, Window, WindowBounds, WindowOptions, div, img,
    prelude::*, px, rgb, size, uniform_list,
};
use std::{
    fs::File,
    io::Read,
    ops::Range,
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
        _ => match cx.global::<Preferences>().app_link_policy(&url) {
            "always" => cx.open_url(url.as_str()),
            "ask" => {
                let answer = window.prompt(
                    PromptLevel::Info,
                    "Open this link in another app?",
                    Some(url.as_str()),
                    &["Cancel", "Open", "Always Open"],
                    cx,
                );
                cx.spawn(async move |cx| {
                    if let Ok(choice @ (1 | 2)) = answer.await {
                        let _ = cx.update(|cx| {
                            if choice == 2 {
                                let _ = cx.global::<Preferences>().set(Change::TrustedLink {
                                    url: url.to_string(),
                                    allow: true,
                                });
                            }
                            cx.open_url(url.as_str());
                        });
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

impl Content {
    fn directory_entry(&self, index: usize) -> Option<&rex_api::files::Entry> {
        match self {
            Self::Directory(dir) => dir.entries.get(index),
            _ => None,
        }
    }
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
    let preferred = if items.is_empty() {
        size(px(420.), px(178.))
    } else {
        size(px(720.), px(500.))
    };
    let initial = crate::initial_window_size(preferred, cx);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Quick Look".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::centered(initial, cx)),
        window_min_size: Some(size(px(300.), px(200.)).min(&initial)),
        ..auxiliary::options()
    };
    cx.open_window(options, |window, cx| {
        window.set_window_title("Quick Look");
        cx.new(|cx| {
            auxiliary::observe_theme(window, cx);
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

    fn navigation(&self, c: Colors, cx: &Context<Self>) -> gpui::Div {
        let mut bar = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(46.))
            .px(px(12.))
            .flex_shrink_0();
        if self.items.len() > 1 {
            for (label, at, icon) in [
                (
                    "Previous (Left Arrow)",
                    self.selected.checked_sub(1),
                    line_icon(&[&[(10, 3), (5, 8), (10, 13)]]),
                ),
                (
                    "Next (Right Arrow)",
                    (self.selected + 1 < self.items.len()).then_some(self.selected + 1),
                    line_icon(&[&[(6, 3), (11, 8), (6, 13)]]),
                ),
            ] {
                let button = div()
                    .id(label)
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .child(icon);
                bar = bar.child(if let Some(index) = at {
                    button
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(c.hover)))
                        .tooltip(move |w, cx| hint(label, w, cx))
                        .on_click(cx.listener(move |view, _, _, cx| view.select(index, cx)))
                } else {
                    button.text_color(rgb(c.line))
                });
            }
            bar = bar.child(div().text_color(rgb(c.muted)).child(format!(
                "{} of {}",
                self.selected + 1,
                self.items.len()
            )));
        }
        if self.selected_file().is_some() {
            bar = bar.child(
                list_action_button("open-preview-file", "Open", c)
                    .ml_auto()
                    .on_click(
                        cx.listener(|view, _, window, cx| view.open_selected_file(window, cx)),
                    ),
            );
        } else if let Content::Link(url) = &self.content {
            let url = url.clone();
            bar = bar.child(
                list_action_button("open-url", "Open Link", c)
                    .ml_auto()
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
            );
        }
        bar
    }

    fn heading(&self, item: &str, c: Colors) -> gpui::Div {
        let (item, file) = match &self.content {
            Content::Directory(dir) => (dir.path.as_str(), Some((dir.path.clone(), None))),
            _ if is_file_link(item) => {
                let file = file_operand(item, self.source.local)
                    .unwrap_or_else(|_| (item.to_owned(), None));
                (item, Some(file))
            }
            _ => (item, None),
        };
        let (name, detail) = if let Some((path, line)) = file {
            let path = Path::new(&path);
            let mut name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned();
            if let Some(number) = line {
                name.push_str(&format!(":{number}"));
            }
            (
                name,
                path.parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )
        } else {
            let name = url(item)
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_else(|| "Link".into());
            (name, item.to_owned())
        };
        let full = item.to_owned();
        div()
            .flex_shrink_0()
            .px(px(16.))
            .py(px(10.))
            .border_b_1()
            .border_color(rgb(c.line))
            .child(
                div()
                    .id("preview-source")
                    .tooltip(move |w, cx| hint(full.clone(), w, cx))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .child(name),
                    )
                    .when(!detail.is_empty(), |row| {
                        row.child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(c.muted))
                                .child(detail),
                        )
                    }),
            )
    }

    fn directory_list(
        &self,
        dir: &rex_api::files::Directory,
        c: Colors,
        cx: &Context<Self>,
    ) -> gpui::Div {
        if dir.entries.is_empty() && !dir.truncated {
            return div()
                .p(px(16.))
                .text_color(rgb(c.muted))
                .child("This folder is empty.");
        }
        let count = dir.entries.len() + usize::from(dir.truncated);
        div().size_full().px(px(6.)).overflow_hidden().child(
            uniform_list(
                ("preview-directory", self.revision),
                count,
                cx.processor(move |preview, range: Range<usize>, window, cx| {
                    let width =
                        window.viewport_size().width - px(2. * (10. + 1. + 6. + 10.) + 16. + 10.);
                    range
                        .map(|index| {
                            let row = div()
                                .id(("preview-directory-entry", index))
                                .flex()
                                .items_center()
                                .px(px(10.))
                                .h(px(32.));
                            let Some(entry) = preview.content.directory_entry(index) else {
                                return row.text_color(rgb(c.muted)).child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child("More entries are available on the host."),
                                );
                            };
                            let name = gpui::SharedString::from(entry.name.clone());
                            let label = auxiliary::file_label(name.clone(), width, window, cx);
                            let icon = if entry.directory {
                                line_icon(&[&[
                                    (1, 4),
                                    (6, 4),
                                    (8, 6),
                                    (15, 6),
                                    (15, 13),
                                    (1, 13),
                                    (1, 4),
                                ]])
                            } else {
                                line_icon(&[
                                    &[(3, 1), (9, 1), (13, 5), (13, 15), (3, 15), (3, 1)],
                                    &[(9, 1), (9, 5), (13, 5)],
                                ])
                            };
                            row.cursor_pointer()
                                .rounded(px(6.))
                                .gap(px(10.))
                                .tooltip(move |w, cx| hint(name.clone(), w, cx))
                                .hover(move |s| s.bg(rgb(c.hover)))
                                .child(
                                    div()
                                        .text_color(rgb(if entry.directory {
                                            c.accent
                                        } else {
                                            c.muted
                                        }))
                                        .child(icon),
                                )
                                .child(div().flex_1().min_w_0().truncate().child(label))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(entry) = view.content.directory_entry(index) {
                                        view.items.insert(view.selected + 1, entry.path.clone());
                                        view.select(view.selected + 1, cx);
                                    }
                                }))
                        })
                        .collect()
                }),
            )
            .size_full(),
        )
    }

    fn body(&self, c: Colors, cx: &Context<Self>) -> gpui::Div {
        let message = |title: &'static str, detail: String| {
            div()
                .my_auto()
                .flex_shrink_0()
                .p(px(20.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .text_center()
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(div().max_w_full().text_color(rgb(c.muted)).child(detail))
        };
        match &self.content {
            Content::Empty => message(
                "Nothing to preview",
                "Show a file path or link in the terminal, then try again.".into(),
            ),
            Content::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(c.muted))
                .child("Loading preview…"),
            Content::Error(error) => message("Preview unavailable", error.clone()),
            Content::Text(text) => div()
                .px(px(16.))
                .py(px(10.))
                .text_size(px(14.))
                .line_height(px(21.))
                .child(text.clone()),
            Content::Directory(dir) => self.directory_list(dir, c, cx),
            Content::Image(image) => div().size_full().p(px(10.)).child(
                img(image.clone())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain),
            ),
            Content::Link(url) => message("Open in another app", url.clone()),
        }
    }
}
impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::appearance(window, cx);
        let navigation = self.items.len() > 1
            || self.selected_file().is_some()
            || matches!(self.content, Content::Link(_));
        auxiliary::frame(window, c.background, c.text)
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
            .child(auxiliary::titlebar(window, "Quick Look", c.text, c.hover))
            .child(
                div()
                    .mx(px(10.))
                    .when(!navigation, |v| v.mb(px(10.)))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .bg(rgb(c.field))
                    .border_1()
                    .border_color(rgb(c.line))
                    .rounded(px(9.))
                    .overflow_hidden()
                    .when_some(self.items.get(self.selected), |v, item| {
                        v.child(self.heading(item, c))
                    })
                    .child(
                        div()
                            .id("preview-body")
                            .flex_1()
                            .min_h_0()
                            .my(px(6.))
                            .when(
                                matches!(
                                    self.content,
                                    Content::Empty | Content::Error(_) | Content::Link(_)
                                ),
                                |body| body.flex().flex_col(),
                            )
                            .when(!matches!(self.content, Content::Directory(_)), |body| {
                                body.overflow_y_scroll().track_scroll(&self.scroll)
                            })
                            .child(self.body(c, cx)),
                    ),
            )
            .when(navigation, |v| v.child(self.navigation(c, cx)))
            .children(window_resize_handles(window))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolled_directory_rows_keep_full_targets_and_skip_the_truncation_notice() {
        let content = Content::Directory(rex_api::files::Directory {
            path: "/docs".into(),
            home: String::new(),
            entries: (0..512)
                .map(|i| rex_api::files::Entry {
                    name: format!("report {i}.txt"),
                    path: format!("/docs/report {i}.txt"),
                    directory: false,
                    symlink: false,
                })
                .collect(),
            truncated: true,
        });
        let last = content.directory_entry(511).unwrap();
        assert_eq!(last.name, "report 511.txt");
        assert_eq!(last.path, "/docs/report 511.txt");
        assert!(content.directory_entry(512).is_none());
        assert!(Content::Loading.directory_entry(511).is_none());
    }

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
