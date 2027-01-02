use super::*;
use crate::{
    settings::text_field::{FieldEvent, TextField},
    workspace::forward_link::ForwardLink,
    workspace::forwards::Forwards,
};
use anyhow::{Context as _, Result, ensure};
use gpui::{
    App, AsyncApp, ClickEvent, EntityId, RenderImage, SharedString, StyledText, UnderlineStyle, img,
};
use rex_api::connection::call_block_method;
use rex_api::workspace::BlockEvent;
use serde::Deserialize;
use std::{io::Cursor, rc::Rc, sync::Arc};
use url::Url;

mod document;

pub(super) const CREATOR: &str = "org.rexorz.browser";
pub(super) const FLAVOR: &str = "org.rexorz.browser.browser";
const MAX_URL: usize = 4_096;
const BYTE_LIMIT: u64 = 2 * 1024 * 1024;
const DISPLAY_LIMIT: usize = 256 * 1024;
const FETCH_LIMIT: Duration = Duration::from_secs(12);
const REDIRECTS: usize = 5;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
struct BrowserState {
    url: String,
    title: String,
    can_go_back: bool,
    can_go_forward: bool,
    reload_seq: u64,
}

#[derive(Clone)]
struct Source {
    socket: PathBuf,
    session: String,
    block: String,
    read_only: bool,
    remote: bool,
}

impl Source {
    fn forward_link(&self, url: &Url) -> Option<ForwardLink> {
        self.remote
            .then(|| ForwardLink::parse(url.as_str()))
            .flatten()
    }

    fn call(&self, method: &str, args: Value) -> Result<BrowserState> {
        let method = format!("{CREATOR}.{method}");
        run_file_task(call_block_method(
            &self.socket,
            &self.session,
            &self.block,
            &method,
            args,
        ))
    }
}

enum Content {
    Html(document::Document),
    Text(SharedString),
    Image(Arc<RenderImage>),
}

struct Page {
    status: String,
    mime: String,
    bytes: Option<usize>,
    content: Content,
}

impl Page {
    fn title(&self) -> Option<&str> {
        match &self.content {
            Content::Html(doc) if !doc.title.is_empty() => Some(&doc.title),
            _ => None,
        }
    }
}

enum Response {
    Redirect(Url),
    Page(Page),
}

fn usable_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port() != Some(0)
        && url.as_str().len() <= MAX_URL
}

fn address(value: &str) -> Result<Url> {
    let input = value.trim();
    ensure!(
        !input.is_empty()
            && input.len() <= MAX_URL
            && !value.chars().any(char::is_control)
            && !input.contains('\\'),
        "Enter a valid HTTP or HTTPS address"
    );
    if let Ok(url) = Url::parse(input)
        && usable_url(&url)
    {
        return Ok(url);
    }
    let local = format!("http://{input}");
    if ForwardLink::parse(&local).is_some()
        && let Ok(url) = Url::parse(&local)
        && usable_url(&url)
    {
        return Ok(url);
    }
    anyhow::bail!("Enter an http:// or https:// address, or localhost:port")
}

fn decode_png(bytes: &[u8]) -> Result<Arc<RenderImage>> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2_048);
    limits.max_image_height = Some(2_048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let mut pixels = reader.decode()?.into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

fn redirect_destination(url: &Url, transport: Option<&str>, location: &str) -> Result<Url> {
    let mut destination = url.join(location)?;
    ensure!(usable_url(&destination), "Unsupported redirect address");
    if let Some(transport) = transport
        && destination.origin() == Url::parse(transport)?.origin()
    {
        destination.set_host(url.host_str())?;
        destination
            .set_port(url.port())
            .map_err(|_| anyhow::anyhow!("Invalid redirect port"))?;
    }
    ensure!(
        ForwardLink::parse(url.as_str()).is_some()
            || ForwardLink::parse(destination.as_str()).is_none(),
        "Blocked a redirect from an external address to loopback"
    );
    Ok(destination)
}

fn inspect_response(
    url: &Url,
    transport_url: &str,
    forwarded: bool,
    remaining: Duration,
) -> Result<Response> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(remaining))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false);
    let config = if forwarded {
        config.proxy(None)
    } else {
        config
    };
    let agent = ureq::Agent::new_with_config(config.build());
    let mut response = agent.get(transport_url).call()?;
    let status = response.status();
    if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
        && let Some(location) = response.headers().get("location")
    {
        let destination =
            redirect_destination(url, forwarded.then_some(transport_url), location.to_str()?)?;
        return Ok(Response::Redirect(destination));
    }
    let mime = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let is_html = matches!(mime.as_str(), "text/html" | "application/xhtml+xml");
    let is_json = mime == "application/json" || mime.ends_with("+json");
    if !(is_html || is_json || mime == "image/png" || mime.is_empty() || mime.starts_with("text/"))
    {
        return Ok(Response::Page(Page {
            status: status.to_string(),
            bytes: response
                .headers()
                .get("content-length")
                .and_then(|value| value.to_str().ok()?.parse().ok()),
            mime,
            content: Content::Text(
                "Open this address in your browser to view its contents.".into(),
            ),
        }));
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(BYTE_LIMIT)
        .read_to_vec()?;
    let content = if is_html {
        Content::Html(document::parse(&String::from_utf8_lossy(&bytes), url))
    } else if mime == "image/png" {
        Content::Image(decode_png(&bytes)?)
    } else if is_json {
        let value: Value = serde_json::from_slice(&bytes).context("Invalid JSON response")?;
        Content::Text(display_text(&serde_json::to_string_pretty(&value)?))
    } else {
        Content::Text(display_text(&String::from_utf8_lossy(&bytes)))
    };
    Ok(Response::Page(Page {
        status: status.to_string(),
        mime,
        bytes: Some(bytes.len()),
        content,
    }))
}

fn display_text(text: &str) -> SharedString {
    if text.len() <= DISPLAY_LIMIT {
        return text.to_owned().into();
    }
    let end = text.floor_char_boundary(DISPLAY_LIMIT);
    format!("{}\n\nDisplay limited to 256 KiB.", &text[..end]).into()
}

pub(super) struct BrowserPane {
    source: Source,
    forwards: Entity<Forwards>,
    reader: EntityId,
    reader_origin: Option<String>,
    workspace_focus: FocusHandle,
    address: Entity<TextField>,
    state: BrowserState,
    state_received: bool,
    state_revision: u64,
    last_event: u64,
    generation: u64,
    scroll: ScrollHandle,
    page: Option<Page>,
    external: Option<String>,
    forwarded: Option<String>,
    error: Option<String>,
    loading: bool,
    request: Option<gpui::Task<()>>,
    fetch: Option<gpui::Task<()>>,
}

impl BrowserPane {
    fn new(
        source: Source,
        forwards: Entity<Forwards>,
        workspace_focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|pane, cx| pane.retire(None, cx)).detach();
        let mut pane = Self {
            source,
            forwards,
            reader: cx.entity_id(),
            reader_origin: None,
            workspace_focus,
            address: cx.new(|cx| TextField::text(String::new(), cx)),
            state: BrowserState::default(),
            state_received: false,
            state_revision: 0,
            last_event: 0,
            generation: 0,
            scroll: ScrollHandle::new(),
            page: None,
            external: None,
            forwarded: None,
            error: None,
            loading: false,
            request: None,
            fetch: None,
        };
        pane.call("get", json!({}), cx);
        pane
    }

    fn retire(&mut self, window: Option<&mut Window>, cx: &mut App) {
        self.request = None;
        self.fetch = None;
        self.set_reader_origin(None, cx);
        self.discard_page(window, cx);
    }

    fn set_reader_origin(&mut self, origin: Option<&str>, cx: &mut App) {
        if self.reader_origin.as_deref() == origin {
            return;
        }
        if let Some(previous) = self.reader_origin.take() {
            self.forwards.update(cx, |forwards, cx| {
                forwards.release_reader(&self.source.session, previous, self.reader, cx);
            });
        }
        self.reader_origin = origin.map(str::to_owned);
        self.external = None;
        self.forwarded = None;
    }

    fn discard_page(&mut self, window: Option<&mut Window>, cx: &mut App) {
        if let Some(Page {
            content: Content::Image(image),
            ..
        }) = self.page.take()
        {
            cx.drop_image(image, window);
        }
    }

    fn title(&self) -> &str {
        if !self.state.title.is_empty() {
            return &self.state.title;
        }
        self.page
            .as_ref()
            .and_then(Page::title)
            .unwrap_or("Browser")
    }

    fn call(&mut self, method: &'static str, args: Value, cx: &mut Context<Self>) {
        if (self.source.read_only && method != "get") || self.request.is_some() {
            return;
        }
        let source = self.source.clone();
        let revision = self.state_revision;
        self.error = None;
        let request = cx.background_spawn(async move { source.call(method, args) });
        self.request = Some(cx.spawn(async move |weak, cx| {
            let result = request.await;
            let _ = weak.update(cx, |pane, cx| {
                pane.request = None;
                match result {
                    Ok(state) if pane.state_revision == revision => {
                        pane.apply_state(state, None, cx)
                    }
                    Ok(_) => {}
                    Err(error) => pane.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn navigate(&mut self, input: &str, cx: &mut Context<Self>) {
        match address(input) {
            Ok(url)
                if url.as_str() == self.state.url
                    && self.error.is_some()
                    && self.page.is_none() =>
            {
                self.call("reload", json!({}), cx);
            }
            Ok(url) => self.call("navigate", json!({"url": url.as_str()}), cx),
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    fn event(&mut self, event: &BlockEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.session != self.source.session
            || event.creator != CREATOR
            || event.name != "changed"
            || event.seq <= self.last_event
        {
            return;
        }
        if let Ok(state) = serde_json::from_value(event.payload.clone()) {
            self.last_event = event.seq;
            self.state_revision = self.state_revision.wrapping_add(1);
            self.apply_state(state, Some(window), cx);
        }
    }

    fn apply_state(
        &mut self,
        state: BrowserState,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let address_changed = self.state.url != state.url;
        let should_load = address_changed || self.state.reload_seq != state.reload_seq;
        if address_changed {
            self.address
                .update(cx, |field, cx| field.set_value(state.url.clone(), cx));
        }
        self.state_received = true;
        self.state = state;
        if should_load {
            self.load(window, cx);
        }
        cx.notify();
    }

    fn load(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.fetch = None;
        self.discard_page(window, cx);
        self.scroll.set_offset(gpui::Point::default());
        self.loading = false;
        self.error = None;
        self.external = None;
        self.forwarded = None;
        if self.state.url.is_empty() {
            self.set_reader_origin(None, cx);
            return;
        }
        let url = match address(&self.state.url) {
            Ok(url) => url,
            Err(error) => {
                self.set_reader_origin(None, cx);
                self.error = Some(error.to_string());
                return;
            }
        };
        let link = self.source.forward_link(&url);
        self.set_reader_origin(link.as_ref().map(|link| link.target.as_str()), cx);
        if self.source.read_only && link.is_some() {
            self.set_reader_origin(None, cx);
            self.error = Some("Port forwarding requires a writable workspace.".into());
            return;
        }
        let source = self.source.clone();
        self.loading = true;
        self.fetch = Some(cx.spawn(async move |weak, cx| {
            let timer = cx.background_executor().timer(FETCH_LIMIT);
            let job = fetch_navigation(url, source, weak.clone(), generation, cx);
            let result = match futures_util::future::select(Box::pin(job), timer).await {
                futures_util::future::Either::Left((result, _)) => result,
                futures_util::future::Either::Right(_) => Err(anyhow::anyhow!("Request timed out")),
            };
            let _ = weak.update(cx, |pane, cx| {
                if pane.generation != generation {
                    return;
                }
                pane.fetch = None;
                pane.loading = false;
                match result {
                    Ok(page) => {
                        if !pane.source.read_only
                            && let Some(title) = page.title().filter(|title| *title != pane.state.title)
                        {
                            let args = json!({"title":title,"url":pane.state.url,"reload_seq":pane.state.reload_seq});
                            let source = pane.source.clone();
                            cx.background_spawn(async move {
                                let _ = source.call("set_title", args);
                            }).detach();
                        }
                        pane.page = Some(page);
                    }
                    Err(error) => {
                        if pane.external.is_none() {
                            pane.set_reader_origin(None, cx);
                        }
                        pane.error = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        }));
    }
}

async fn fetch_navigation(
    mut url: Url,
    source: Source,
    pane: gpui::WeakEntity<BrowserPane>,
    generation: u64,
    cx: &mut AsyncApp,
) -> Result<Page> {
    let start = Instant::now();
    for _ in 0..=REDIRECTS {
        let link = source.forward_link(&url);
        ensure!(
            !source.read_only || link.is_none(),
            "Port forwarding requires a writable workspace"
        );
        let lease = pane.update(cx, |pane, cx| {
            ensure!(pane.generation == generation, "Navigation changed");
            pane.set_reader_origin(link.as_ref().map(|link| link.target.as_str()), cx);
            Ok(link.map(|link| {
                let task = pane.forwards.update(cx, |forwards, cx| {
                    forwards.reader_listener(&source.session, &link, pane.reader, cx)
                });
                (link, task)
            }))
        })??;
        let (transport, forwarded) = if let Some((link, task)) = lease {
            let listener = task.await.map_err(anyhow::Error::msg)?;
            let address = link.local_url(&listener)?;
            let endpoint = Url::parse(&listener)?.origin().ascii_serialization();
            let authority = endpoint
                .split_once("://")
                .context("Missing Rex listener authority")?
                .1;
            (address, Some(authority.to_owned()))
        } else {
            (url.to_string(), None)
        };
        pane.update(cx, |pane, cx| {
            ensure!(pane.generation == generation, "Navigation changed");
            pane.external = Some(transport.clone());
            pane.forwarded.clone_from(&forwarded);
            cx.notify();
            Ok(())
        })??;
        let remaining = FETCH_LIMIT.saturating_sub(start.elapsed());
        ensure!(!remaining.is_zero(), "Request timed out");
        let logical = url.clone();
        let response = cx
            .background_spawn(async move {
                inspect_response(&logical, &transport, forwarded.is_some(), remaining)
            })
            .await?;
        match response {
            Response::Page(page) => return Ok(page),
            Response::Redirect(next) => url = next,
        }
    }
    anyhow::bail!("Too many redirects")
}

impl WorkspaceUi {
    pub(super) fn clear_browsers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (_, pane) in self.connection.pane_registry.browsers.drain() {
            pane.update(cx, |pane, cx| pane.retire(Some(window), cx));
        }
    }

    pub(super) fn sync_browsers(
        &mut self,
        session: Option<&str>,
        visible: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connection.pane_registry.browsers.retain(|id, pane| {
            if visible.contains(id) {
                return true;
            }
            pane.update(cx, |pane, cx| pane.retire(Some(window), cx));
            false
        });
        if !self.connection.pane_registry.browser_titles.is_empty() {
            let live: HashSet<_> = self
                .connection
                .session
                .state
                .iter()
                .flat_map(|state| {
                    state
                        .sessions
                        .iter()
                        .filter_map(|session| state.session_view(&session.session_id))
                })
                .flat_map(|view| &view.windows)
                .flat_map(|tab| &tab.layers)
                .flat_map(|layer| &layer.blocks)
                .filter(|block| block.creator_name == CREATOR)
                .map(|block| block.block_id.as_str())
                .collect();
            self.connection
                .pane_registry
                .browser_titles
                .retain(|id, _| live.contains(id.as_str()));
        }
        let Some(session) = session else { return };
        let origin = self.connection.identity.id;
        for id in visible {
            if self.connection.pane_registry.browsers.contains_key(&id) {
                continue;
            }
            let source = Source {
                socket: self.connection.identity.socket.clone(),
                session: session.to_owned(),
                block: id.clone(),
                read_only: self.connection.identity.read_only,
                remote: !self.connection.identity.is_local(),
            };
            let pane = cx.new(|cx| {
                BrowserPane::new(
                    source,
                    self.connection.port_forwards.clone(),
                    self.focus.clone(),
                    cx,
                )
            });
            self.connection
                .pane_registry
                .browsers
                .insert(id.clone(), pane.clone());
            cx.observe(&pane, move |ui, pane, cx| {
                let Some(host) = ui.host_connection_mut(origin) else {
                    return;
                };
                if host.pane_registry.browsers.get(&id) != Some(&pane) {
                    return;
                }
                let title = pane.read(cx).title();
                if host
                    .pane_registry
                    .browser_titles
                    .get(&id)
                    .map(String::as_str)
                    != Some(title)
                {
                    host.pane_registry
                        .browser_titles
                        .insert(id.clone(), title.to_owned());
                    cx.notify();
                }
            })
            .detach();
        }
    }

    pub(super) fn update_browser_events(
        &mut self,
        events: &[BlockEvent],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for event in events {
            if let Some(pane) = self.connection.pane_registry.browsers.get(&event.block) {
                pane.update(cx, |pane, cx| pane.event(event, window, cx));
            }
        }
    }
}

impl HostConnection {
    pub(super) fn browser_title<'a>(&'a self, block: &WorkspaceBlock) -> Option<&'a str> {
        (block.creator_name == CREATOR && !block.has_custom_label()).then(|| {
            self.pane_registry
                .browser_titles
                .get(&block.block_id)
                .map_or("Browser", String::as_str)
        })
    }

    pub(super) fn tab_display_title(
        &self,
        state: &WorkspaceState,
        tab: &WorkspaceWindow,
        prefer_generated: bool,
    ) -> String {
        if tab.custom_label().is_none()
            && let Some(title) = tab
                .title_block()
                .and_then(|block| self.browser_title(block))
        {
            return title.to_owned();
        }
        state.tab_title(tab, prefer_generated)
    }
}

impl Render for BrowserPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        let ready = !self.source.read_only && self.request.is_none();
        let nav = |id, text, title, enabled, cx: &mut Context<Self>| {
            control(id, text, enabled, c)
                .tooltip(move |window, cx| crate::presentation::hint(title, window, cx))
                .when(enabled, |button| {
                    button.on_click(cx.listener(move |pane, _, _, cx| {
                        pane.call(id, json!({}), cx);
                    }))
                })
        };
        let address = if self.source.read_only {
            div()
                .text_color(rgb(c.muted))
                .truncate()
                .child(self.state.url.clone())
        } else {
            let pane = cx.weak_entity();
            let focus = self.workspace_focus.clone();
            let submit: FieldEvent = Rc::new(move |value, window, cx| {
                let _ = pane.update(cx, |pane, cx| pane.navigate(value, cx));
                focus.focus(window);
            });
            self.address.update(cx, |field, cx| {
                field.configure(
                    self.state.url.clone(),
                    "URL or localhost:port".into(),
                    None,
                    Some(submit),
                    window,
                    cx,
                );
            });
            div()
                .capture_key_down(cx.listener(|pane, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" && !pane.address.read(cx).is_composing() {
                        pane.address
                            .update(cx, |field, cx| field.set_value(pane.state.url.clone(), cx));
                        pane.workspace_focus.focus(window);
                        cx.stop_propagation();
                    }
                }))
                .child(self.address.clone())
        };
        let external = self.external.clone();
        let actions = div()
            .flex()
            .items_center()
            .gap_1()
            .child(nav(
                "back",
                "←",
                "Back",
                ready && self.state.can_go_back,
                cx,
            ))
            .child(nav(
                "forward",
                "→",
                "Forward",
                ready && self.state.can_go_forward,
                cx,
            ))
            .child(nav(
                "reload",
                "↻",
                "Reload",
                ready && !self.state.url.is_empty(),
                cx,
            ));
        let header = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(6.))
            .border_b_1()
            .border_color(rgb(c.line))
            .bg(rgb(c.panel))
            .child(actions)
            .child(address.min_w(px(100.)).flex_1())
            .child(
                control("open-external", "Open in Browser", external.is_some(), c)
                    .when_some(external, |button, url| {
                        button.on_click(move |_, _, cx| cx.open_url(&url))
                    }),
            );
        let mut body = div()
            .id("reader-body")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        if let Some(page) = &self.page {
            body = body.child(page_content(&page.content, c, !self.source.read_only, cx));
        } else {
            let note = if !self.state_received && self.error.is_none() {
                "Connecting to the Browser block…"
            } else if self.loading {
                "Loading page…"
            } else if self.state.url.is_empty() && !self.source.read_only {
                "Enter a URL or localhost:port above to inspect locally."
            } else if self.state.url.is_empty() {
                "This block has no address."
            } else {
                "Page unavailable"
            };
            body = body.child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_4()
                    .text_center()
                    .text_color(rgb(c.muted))
                    .child(note)
                    .when(
                        self.state_received && self.state.url.is_empty() && !self.source.read_only,
                        |view| {
                            view.child(
                                div().text_sm().child(
                                    "Remote localhost ports forward automatically over Rex.",
                                ),
                            )
                        },
                    ),
            );
        }
        let info = self.page.as_ref().map(|page| {
            let mime = if page.mime.is_empty() {
                "Unknown type"
            } else {
                &page.mime
            };
            let mut info = format!("{} · {mime}", page.status);
            if let Some(bytes) = page.bytes {
                info.push_str(&format!(" · {bytes} bytes"));
            }
            info
        });
        let status = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(5.))
            .border_t_1()
            .border_color(rgb(c.line))
            .text_size(px(11.))
            .when_some(info, |row, info| {
                row.child(div().text_color(rgb(c.muted)).child(info))
            })
            .when_some(self.forwarded.clone(), |row, endpoint| {
                row.child(
                    div()
                        .px(px(6.))
                        .rounded(px(4.))
                        .bg(rgb(c.tab_well))
                        .child(format!("Forwarded → {endpoint}")),
                )
            })
            .when(self.source.read_only, |row| {
                row.child(div().text_color(rgb(c.muted)).child("Read-only workspace"))
            })
            .when_some(self.error.clone(), |row, error| {
                row.child(div().min_w_0().text_color(rgb(c.text)).child(error))
            });
        div()
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_color(rgb(c.text))
            .bg(rgb(c.background))
            .on_mouse_down(MouseButton::Left, {
                let focus = self.workspace_focus.clone();
                move |_, window, _| focus.focus(window)
            })
            .child(header)
            .child(body)
            .when(
                self.page.is_some()
                    || self.forwarded.is_some()
                    || self.error.is_some()
                    || self.source.read_only,
                |view| view.child(status),
            )
    }
}

fn control(
    id: &'static str,
    text: &'static str,
    enabled: bool,
    c: Chrome,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .min_w(px(28.))
        .h(px(29.))
        .px(px(6.))
        .rounded(px(5.))
        .text_size(px(12.))
        .text_color(rgb(if enabled { c.text } else { c.muted }))
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .tab_index(0)
                .hover(move |s| s.bg(rgb(c.hover)))
        })
        .child(text)
}

fn page_content(
    content: &Content,
    c: Chrome,
    can_navigate: bool,
    cx: &mut Context<BrowserPane>,
) -> gpui::Div {
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p_4()
        .text_size(px(14.))
        .min_w_0();
    match content {
        Content::Html(doc) => {
            for (i, block) in doc.blocks.iter().enumerate() {
                let mut text = String::new();
                let mut links = Vec::new();
                let mut ranges = Vec::new();
                for part in &block.parts {
                    let start = text.len();
                    text.push_str(&part.text);
                    if can_navigate && let Some(url) = &part.link {
                        links.push(url.to_string());
                        ranges.push(start..text.len());
                    }
                }
                let link_style = gpui::HighlightStyle {
                    color: Some(rgb(c.accent).into()),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let styled = StyledText::new(text)
                    .with_highlights(ranges.iter().cloned().map(|range| (range, link_style)));
                let mut row = div().min_w_0();
                if !links.is_empty() {
                    let pane = cx.weak_entity();
                    let layout = styled.layout().clone();
                    row = row.child(
                        div()
                            .id(("document-link", i))
                            .cursor_pointer()
                            .child(styled)
                            .on_click(move |event, _, cx| {
                                if let ClickEvent::Mouse(event) = event
                                    && let Ok(start) =
                                        layout.index_for_position(event.down.position)
                                    && let Ok(end) = layout.index_for_position(event.up.position)
                                    && let Some(index) = ranges.iter().position(|range| {
                                        range.contains(&start) && range.contains(&end)
                                    })
                                {
                                    let _ = pane
                                        .update(cx, |pane, cx| pane.navigate(&links[index], cx));
                                }
                            }),
                    );
                } else {
                    row = row.child(styled);
                }
                column = column.child(match block.kind {
                    document::Kind::Heading(level) => row
                        .mt(px(4.))
                        .text_size(px(match level {
                            1 => 25.,
                            2 => 20.,
                            _ => 16.,
                        }))
                        .font_weight(FontWeight::SEMIBOLD),
                    document::Kind::Preformatted => row
                        .rounded(px(6.))
                        .p_3()
                        .bg(rgb(c.panel))
                        .font_family("monospace")
                        .text_size(px(13.)),
                    document::Kind::ListItem => {
                        row.pl(px(14.)).border_l_1().border_color(rgb(c.line))
                    }
                    document::Kind::Paragraph => row,
                });
            }
            if doc.blocks.is_empty() {
                column = column
                    .text_color(rgb(c.muted))
                    .child("This page has no readable text.");
            }
        }
        Content::Text(text) => {
            column = column
                .font_family("monospace")
                .text_size(px(13.))
                .child(text.clone())
        }
        Content::Image(image) => {
            let size = image.size(0);
            let image = img(image.clone())
                .w(px(size.width.0 as f32))
                .h(px(size.height.0 as f32))
                .max_w_full()
                .object_fit(gpui::ObjectFit::Contain);
            column = column.items_center().child(image);
        }
    }
    column
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_loopback_and_accepts_only_http_addresses() {
        assert_eq!(
            address(" localhost:8123/api ").unwrap().as_str(),
            "http://localhost:8123/api"
        );
        assert_eq!(
            address("127.0.0.1:3000").unwrap().as_str(),
            "http://127.0.0.1:3000/"
        );
        assert_eq!(
            address("[::1]:8080").unwrap().as_str(),
            "http://[::1]:8080/"
        );
        assert_eq!(
            address("https://example.org/a b").unwrap().as_str(),
            "https://example.org/a%20b"
        );
        for input in [
            "",
            "file:///tmp/a",
            "example.org",
            "https://name:pass@example.org",
            "http://localhost:0/",
            "http://localhost/a\nnext",
            "http://localhost/\\path",
        ] {
            assert!(address(input).is_err(), "{input}");
        }
    }

    #[test]
    fn redirects_cannot_switch_from_external_to_loopback() {
        let external = Url::parse("https://example.org/start").unwrap();
        for location in [
            "http://localhost:8001/app",
            "//127.0.0.1:8001/app",
            "http://[::ffff:127.0.0.1]:8001/app",
        ] {
            assert!(redirect_destination(&external, None, location).is_err());
        }
        assert_eq!(
            redirect_destination(&external, None, "/public")
                .unwrap()
                .as_str(),
            "https://example.org/public"
        );
    }

    #[test]
    fn absolute_redirects_echoing_a_forward_return_to_the_remote_origin() {
        let remote = Url::parse("http://localhost:8001/start").unwrap();
        let listener = Some("http://localhost:49999/start");
        assert_eq!(
            redirect_destination(&remote, listener, "http://localhost:49999/next?q=1#section")
                .unwrap()
                .as_str(),
            "http://localhost:8001/next?q=1#section"
        );
        assert_eq!(
            redirect_destination(&remote, listener, "https://example.org/next")
                .unwrap()
                .as_str(),
            "https://example.org/next"
        );
    }
}
