//! The settings window is shared by all workspaces in this process.
mod accessibility;
mod client_updates;
pub(crate) mod confirmation;
mod controls;
mod custom_actions;
mod dialog;
mod inspector;
mod interface;
mod layouts;
mod navigation;
mod notification_settings;
pub(crate) mod options;
mod plugins;
mod search;
mod server;
mod server_releases;
mod shortcuts;
mod skills;
#[cfg_attr(windows, path = "ssh_agent_status_windows.rs")]
mod ssh_agent_status;
pub(crate) mod text_field;
mod theme_editor;
use crate::settings::text_field::TextField as OptionField;
use crate::workspace::workspace_ui::WorkspaceUi;
use crate::{
    config::preferences::{
        Appearance, BlinkSpeed, Change, CursorShape, KeybindPreset, MAX_PADDING, Preferences,
        ToolbarLayout,
    },
    config::theme,
};
use anyhow::{Context as _, Result};
use dialog::{Edit, PreferenceDialog};
use gpui::{
    App, Context, Div, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Render, ScrollHandle,
    SharedString, TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowDecorations,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use std::sync::Arc;

const EXTENDED_PALETTE_LABEL: &str = "Use extended theme palette";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Section(&'static str),
    Interface,
    Appearance,
    ThemeEditor,
    Terminal,
    Shortcuts,
    Layouts,
    CustomActions,
    CustomActionEditor,
    Plugins,
    PluginInspector,
    ServerVersions,
}

impl Page {
    fn for_action(action: &str) -> Option<Self> {
        if interface::appearance_option(action) {
            return Some(Self::Appearance);
        }
        if let Some(spec) = crate::config::preferences::controls::find(action)
            .map(|setting| &setting.spec)
            .or_else(|| crate::settings::options::find(action))
        {
            return Some(match spec.group() {
                "themes" => Self::Appearance,
                "interface" if action == "client.setting.interface.appearance.scheme" => {
                    Self::Appearance
                }
                "interface" => Self::Interface,
                "terminal" => Self::Terminal,
                "shortcuts" => Self::Shortcuts,
                group => Self::Section(group),
            });
        }
        match action {
            "rexorz.settings.server" => Some(Self::Section("server")),
            "rexorz.settings.custom_actions" => Some(Self::CustomActions),
            "rexorz.settings.plugins" => Some(Self::Plugins),
            "rexorz.plugins.inspector" => Some(Self::PluginInspector),
            "session.layout.save_current" => Some(Self::Layouts),
            id if id.starts_with("client.setting.") => {
                let group = id.strip_prefix("client.setting.")?.split('.').next()?;
                navigation::pages()
                    .into_iter()
                    .map(|(page, _, _)| page)
                    .find(|page| page.navigation_group() == group)
            }
            _ => None,
        }
    }

    fn navigation_group(self) -> &'static str {
        match self {
            Self::Section(group) => group,
            Self::Interface => "interface",
            Self::Appearance | Self::ThemeEditor => "themes",
            Self::Terminal => "terminal",
            Self::ServerVersions => "server",
            Self::Shortcuts => "shortcuts",
            Self::Layouts => "layouts",
            Self::CustomActions | Self::CustomActionEditor => "custom_actions",
            Self::Plugins | Self::PluginInspector => "plugins",
        }
    }

    fn parent(self) -> Option<Self> {
        match self {
            Self::ThemeEditor => Some(Self::Appearance),
            Self::CustomActionEditor => Some(Self::CustomActions),
            Self::PluginInspector => Some(Self::Plugins),
            Self::ServerVersions => Some(Self::Section("server")),
            _ => None,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Section("general") => "General",
            Self::Section("notifications") => "Notifications",
            Self::Section("remote_hosts") => "Remote Hosts",
            Self::Section("integrations") => "Integrations",
            Self::Section("server") => "Server",
            Self::Section("developer") => "Developer",
            Self::Section(_) => "Settings",
            Self::Interface => "Interface",
            Self::Appearance => "Appearance",
            Self::ThemeEditor => "Edit Theme",
            Self::Terminal => "Terminal",
            Self::Shortcuts => "Shortcuts",
            Self::Layouts => "Layouts",
            Self::CustomActions => "Custom Actions",
            Self::CustomActionEditor => "Edit Action",
            Self::Plugins => "Plugins & Bars",
            Self::PluginInspector => "Plugin Inspector",
            Self::ServerVersions => "Server Versions",
        }
    }
}

pub(crate) use plugins::BarPreset;
pub(super) use server::{ServerTarget, refresh_server_access};

pub(super) fn update_workspace_target(target: ServerTarget, cx: &mut App) {
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<Settings>())
    {
        let _ = handle.update(cx, |settings, _, cx| {
            if settings.server.target.source == target.source {
                settings.set_server_target(target, cx);
                cx.notify();
            }
        });
    }
}

pub(super) fn open(section: Option<&str>, target: ServerTarget, cx: &mut App) -> Result<()> {
    open_settings(section, target, None, cx)
}

pub(super) fn open_plugin_inspector(
    target: ServerTarget,
    plugin: Option<String>,
    cx: &mut App,
) -> Result<()> {
    open_settings(Some("rexorz.plugins.inspector"), target, plugin, cx)
}

fn open_settings(
    section: Option<&str>,
    target: ServerTarget,
    plugin: Option<String>,
    cx: &mut App,
) -> Result<()> {
    let page = section.and_then(Page::for_action);
    let edit = match section {
        Some("client.setting.interface.pane_padding.horizontal") => Some(Edit::Padding(false)),
        Some("client.setting.interface.pane_padding.vertical") => Some(Edit::Padding(true)),
        Some("client.setting.terminal.typography.font") => Some(Edit::Font),
        Some("client.setting.terminal.cursor.style") => Some(Edit::CursorStyle),
        Some("client.setting.terminal.cursor.blink") => Some(Edit::BlinkSpeed),
        Some(action) => crate::settings::options::find(action).map(Edit::Option),
        None => None,
    };
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .find_map(|w| w.downcast::<Settings>())
    {
        handle.update(cx, |view, window, cx| {
            view.set_server_target(target, cx);
            if let Some(page) = page {
                view.dismiss_preference(window, cx);
                view.show(page, cx);
                if let Some(plugin) = plugin {
                    view.inspect_plugin(inspector::Selection::Plugin(plugin), cx);
                }
                if section == Some("client.setting.interface.toolbar.layout") {
                    view.scroll.set_offset(Default::default());
                    cx.notify();
                }
            }
            if let Some(edit) = edit {
                view.open_preference(edit, window, cx);
            }
            window.activate_window();
        })?;
        return Ok(());
    }

    let initial_size = crate::initial_window_size(size(px(960.), px(680.)), cx);
    let options = WindowOptions {
        app_id: Some("rexorz".into()),
        window_decorations: Some(WindowDecorations::Client),
        window_background: gpui::WindowBackgroundAppearance::Transparent,
        window_bounds: Some(WindowBounds::centered(initial_size, cx)),
        window_min_size: Some(size(px(500.), px(340.)).min(&initial_size)),
        titlebar: Some(TitlebarOptions {
            title: Some("Rexorz Settings".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        crate::platform::desktop_presence::window_opened(window, cx);
        window.set_window_title("Rexorz Settings");
        cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            cx.observe_global_in::<Preferences>(window, |view: &mut Settings, _, cx| {
                view.preferences = Arc::new(cx.global::<Preferences>().clone());
                if view.page == Page::Section("remote_hosts") {
                    view.refresh_agent_status(cx);
                } else if view.page == Page::ServerVersions {
                    view.sync_server_release_catalog(cx);
                }
                cx.notify();
            })
            .detach();
            cx.observe_global::<crate::plugins::PluginsChanged>(|view, cx| {
                if matches!(view.page, Page::Plugins | Page::PluginInspector) {
                    cx.notify();
                }
            })
            .detach();
            cx.observe_global::<crate::platform::notifications::Health>(|view, cx| {
                if view.page == Page::Section("notifications") {
                    cx.notify();
                }
            })
            .detach();
            cx.observe_global::<crate::workspace::workspace_ui::updates::Updater>(|view, cx| {
                if view.page == Page::Section("general") {
                    cx.notify();
                }
            })
            .detach();
            cx.observe_global::<crate::config::shortcuts::Changed>(|_, cx| cx.notify())
                .detach();
            cx.observe_global::<crate::config::shortcuts::KeymapSnapshot>(|_, cx| cx.notify())
                .detach();
            cx.observe_global::<crate::config::custom_actions::Catalog>(|_, cx| cx.notify())
                .detach();
            cx.observe_global::<crate::config::layouts::LayoutCatalog>(|_, cx| cx.notify())
                .detach();
            cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                .detach();
            let page = page.unwrap_or(Page::Interface);
            let mut view = Settings {
                page,
                preferences: Arc::new(cx.global::<Preferences>().clone()),
                history: page
                    .parent()
                    .map(|parent| (parent, ScrollHandle::new()))
                    .into_iter()
                    .collect(),
                dialog: None,
                search: None,
                reveal: None,
                slider_drag: None,
                theme_editor: None,
                shortcuts: shortcuts::ShortcutsPage::default(),
                layouts: layouts::LayoutsPage::default(),
                custom_editor: None,
                custom_delete: None,
                custom_saving: false,
                plugin_inspector: None,
                inspector_scroll: ScrollHandle::new(),
                focus,
                scroll: ScrollHandle::new(),
                error: None,
                #[cfg(unix)]
                agent_status: String::new(),
                agent_check: None,
                skills: skills::State::default(),
                server: server::ServerSection::new(target, cx),
                accessibility: crate::platform::accessibility::Bridge::new(
                    window,
                    cx,
                    Settings::accessibility_event,
                ),
                accessibility_focus: crate::platform::accessibility::ROOT,
                background_appearance: None,
            };
            view.display(page, cx);
            if let Some(plugin) = plugin {
                view.inspect_plugin(inspector::Selection::Plugin(plugin), cx);
            }
            if let Some(edit) = edit {
                view.open_preference(edit, window, cx);
            }
            view
        })
    })?;
    Ok(())
}

pub(super) fn edit_layout_snapshot(
    target: ServerTarget,
    template: rex_api::workspace::SessionLayoutTemplate,
    include_cwd: bool,
    cx: &mut App,
) {
    if open(Some("session.layout.save_current"), target, cx).is_ok()
        && let Some(window) = cx
            .windows()
            .into_iter()
            .find_map(|window| window.downcast::<Settings>())
    {
        let _ = window.update(cx, |view, window, cx| {
            view.start_layout_edit(template, None, Some(include_cwd), window, cx)
        });
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Colors {
    pub(crate) background: u32,
    pub(crate) tint_enabled: bool,
    pub(crate) blur_supported: bool,
    pub(crate) backdrop_color_supported: bool,
    sidebar: u32,
    pub(crate) field: u32,
    pub(crate) hover: u32,
    pub(crate) line: u32,
    pub(crate) text: u32,
    pub(crate) muted: u32,
    pub(crate) accent: u32,
    pub(crate) selected: u32,
}

// GPUI clips children to a rectangular viewport. Paint the rounded surface
// once and insert dividers between rows, so child fills never square its corners.
struct SettingsRows {
    surface: Div,
    divider: u32,
    has_rows: bool,
}

impl SettingsRows {
    fn child(mut self, row: impl IntoElement) -> Self {
        if self.has_rows {
            self.surface = self
                .surface
                .child(div().h(px(1.)).flex_shrink_0().bg(rgb(self.divider)));
        }
        self.surface = self.surface.child(row);
        self.has_rows = true;
        self
    }
}

impl IntoElement for SettingsRows {
    type Element = Div;

    fn into_element(self) -> Div {
        self.surface
    }
}

pub(crate) fn input_colors(
    window: &Window,
    cx: &gpui::App,
) -> crate::settings::text_field::FieldColors {
    let c = Colors::appearance(window, cx);
    crate::settings::text_field::FieldColors {
        text: c.text,
        muted: c.muted,
        line: c.line,
        field: c.field,
        accent: c.accent,
        selected: c.selected,
    }
}

pub(crate) fn modal_backdrop<V: 'static>(
    id: &'static str,
    dismiss: fn(&mut V, &mut Window, &mut Context<V>),
    cx: &mut Context<V>,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .occlude()
        .child(
            gpui::canvas(
                |_, _, _| (),
                |bounds, (), window, cx| {
                    let scrim = if theme::current(window, cx).dark {
                        0x0000009a
                    } else {
                        0x171a244d
                    };
                    crate::workspace::workspace_ui::paint_window_surface(
                        bounds,
                        gpui::rgba(scrim),
                        window,
                    );
                },
            )
            .absolute()
            .inset_0(),
        )
        .flex()
        .items_center()
        .justify_center()
        .p(px(20.))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, window, cx| {
                dismiss(view, window, cx);
                cx.stop_propagation();
            }),
        )
}

pub(crate) fn modal_panel(id: &'static str, c: Colors) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .tab_group()
        .w(px(450.))
        .max_w_full()
        .rounded(px(14.))
        .bg(rgb(c.field))
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(14.))
        .p(px(18.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(crate) fn list_action_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    c: Colors,
) -> gpui::Stateful<Div> {
    Settings::list_button_style(id, label.into(), c)
        .tab_index(0)
        .min_h(px(30.))
        .px(px(8.))
        .rounded(px(6.))
        .bg(rgb(c.hover))
}

impl Colors {
    pub(crate) fn appearance(window: &Window, cx: &gpui::App) -> Self {
        let theme = theme::current(window, cx);
        let tint_enabled = theme
            .interface
            .as_ref()
            .is_none_or(|ui| ui.colors.is_none());
        let mut colors = if theme.dark {
            Self {
                background: 0x222226,
                tint_enabled,
                blur_supported: window.supports_background_blur(),
                backdrop_color_supported: window.supports_backdrop_color(),
                sidebar: 0x2c2c30,
                field: 0x323236,
                hover: 0x3c3c40,
                line: 0x49494e,
                text: 0xf6f5f4,
                muted: 0xb6b6bb,
                accent: 0x3b8aeb,
                selected: 0x454549,
            }
        } else {
            Self {
                background: 0xf7f7f8,
                tint_enabled,
                blur_supported: window.supports_background_blur(),
                backdrop_color_supported: window.supports_backdrop_color(),
                sidebar: 0xebebed,
                field: 0xffffff,
                hover: 0xededf0,
                line: 0xd8d8db,
                text: 0x232326,
                muted: 0x606065,
                accent: 0x246cbf,
                selected: 0xd8d8db,
            }
        };
        if let Some(saved) = theme.interface.as_ref().and_then(|ui| ui.colors) {
            colors.background = saved.background;
            colors.sidebar = saved.panel;
            colors.field = saved.field;
            colors.text = saved.text;
            colors.muted = saved.muted;
            colors.line = saved.line;
            colors.selected = saved.selected;
            colors.hover = saved.hover;
            colors.accent = saved.accent;
        }
        colors
    }
}

struct Settings {
    preferences: Arc<Preferences>,
    background_appearance: Option<gpui::WindowBackgroundAppearance>,
    dialog: Option<PreferenceDialog>,
    search: Option<search::Search>,
    reveal: Option<SharedString>,
    slider_drag: Option<controls::SliderDrag>,
    theme_editor: Option<theme_editor::ThemeEditor>,
    shortcuts: shortcuts::ShortcutsPage,
    layouts: layouts::LayoutsPage,
    custom_editor: Option<custom_actions::Editor>,
    custom_delete: Option<custom_actions::DeleteDialog>,
    custom_saving: bool,
    plugin_inspector: Option<inspector::Selection>,
    inspector_scroll: ScrollHandle,
    page: Page,
    history: Vec<(Page, ScrollHandle)>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    error: Option<String>,
    #[cfg(unix)]
    agent_status: String,
    agent_check: Option<gpui::Task<()>>,
    skills: skills::State,
    server: server::ServerSection,
    accessibility: crate::platform::accessibility::Bridge,
    accessibility_focus: accesskit::NodeId,
}

impl Settings {
    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page != page {
            if let Some(parent) = page.parent()
                && self.page != parent
            {
                self.show(parent, cx);
            }
            if self.page.parent() == Some(page)
                && self
                    .history
                    .last()
                    .is_some_and(|(previous, _)| *previous == page)
                && let Some((_, scroll)) = self.history.pop()
            {
                self.scroll = scroll;
                self.display(page, cx);
                return;
            }
            self.history
                .push((self.page, std::mem::take(&mut self.scroll)));
            self.display(page, cx);
        }
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.custom_delete.is_some() {
            self.dismiss_custom_delete(window, cx);
            cx.stop_propagation();
        } else if self.layouts.dialog.is_some() {
            self.dismiss_layout_dialog(window, cx);
            cx.stop_propagation();
        } else if self.shortcuts.record.is_some() {
            self.dismiss_recording(window, cx);
            cx.stop_propagation();
        } else if self.dialog.is_some() {
            self.dismiss_preference(window, cx);
            cx.stop_propagation();
        } else if let Some((page, scroll)) = self.history.pop() {
            self.scroll = scroll;
            self.display(page, cx);
            self.focus.focus(window);
            cx.stop_propagation();
        }
    }

    fn display(&mut self, page: Page, cx: &mut Context<Self>) {
        self.custom_delete = None;
        if page != Page::CustomActionEditor {
            self.custom_editor = None;
        }
        if page != Page::ThemeEditor {
            self.theme_editor = None;
        }
        self.history.retain(|(page, _)| page.parent().is_none());
        self.shortcuts.record = None;
        self.layouts.dialog = None;
        self.page = page;
        self.reveal = None;
        self.slider_drag = None;
        self.agent_check = None;
        if page == Page::Terminal {
            crate::settings::options::terminal::load_in_background(cx);
        }
        if page == Page::Section("remote_hosts") {
            self.refresh_agent_status(cx);
        }
        if page == Page::Section("general") {
            self.run_skill_operation(crate::config::agent_skills::Operation::Status, cx);
        }
        if page == Page::Section("integrations") {
            self.run_integration(crate::config::agent_integrations::Operation::Status, cx);
        }
        if page == Page::Section("server") {
            self.refresh_server(cx);
        }
        if page == Page::ServerVersions {
            self.inspect_server_installation(cx);
        }
        if page == Page::Section("notifications") {
            crate::platform::notifications::check(cx);
        }
        self.error = None;
        if page == Page::Layouts {
            self.refresh_layouts(cx);
        }
        cx.notify();
    }

    fn persist_preference(change: Change, cx: &App) -> impl Future<Output = Result<()>> + use<> {
        let queued = cx.global::<Preferences>().set_persisted(change);
        async move {
            use anyhow::Context as _;
            queued?.await.context("Preference writer stopped")?
        }
    }

    fn change(&mut self, change: Change, cx: &mut Context<Self>) {
        let save = Self::persist_preference(change, cx);
        self.error = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            if let Err(error) = save.await {
                let _ = view.update(cx, |settings, cx| {
                    settings.error = Some(format!("Could not save setting. {error:#}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn with_workspace(
        &mut self,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut WorkspaceUi, &mut Window, &mut Context<WorkspaceUi>),
    ) {
        self.error = None;
        let source = self.server.target.source;
        if let Some(handle) = cx
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<WorkspaceUi>())
            .find(|window| {
                window
                    .entity(cx)
                    .is_ok_and(|entity| entity.entity_id() == source)
            })
        {
            if let Err(error) = handle.update(cx, run) {
                self.error = Some(error.to_string());
            }
        } else {
            self.error = Some("Open a workspace to run the action".into());
        }
        cx.notify();
    }

    fn options_list(
        &self,
        group: &'static str,
        window: &Window,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let specs: Vec<_> = crate::settings::options::all()
            .filter(|s| {
                s.group() == group
                    && prefs.shows_option(s)
                    && s.id != crate::settings::options::general::AGENT_SKILL_ENABLED
            })
            .collect();
        let section = |id: &str| {
            if id.starts_with("client.setting.terminal.selection.") {
                Some("Selection")
            } else if id == options::terminal::DEFAULT_FOLDER {
                Some("New Sessions")
            } else {
                crate::settings::options::desktop::general_section(id)
            }
        };
        let mut list = div().flex().flex_col().gap(px(26.));
        for batch in specs.chunk_by(|a, b| section(a.id) == section(b.id)) {
            let mut rows = Self::list_group(c);
            for &spec in batch {
                rows = rows.child(self.option_row(spec, prefs, c, cx));
                if spec.id == options::terminal::SELECTION_BG {
                    rows = rows.child(Self::selection_preview(prefs, &theme::current(window, cx)));
                }
                if spec.id == options::terminal::DEFAULT_FOLDER {
                    rows = rows.child(Self::list_button(
                        "choose-default-folder",
                        "Choose Folder…",
                        c,
                        cx,
                        |_, cx| Self::choose_default_folder(cx),
                    ));
                }
            }
            list = list.child(match section(batch[0].id) {
                Some(title) => Self::section(title).child(rows),
                None => rows.into_element(),
            });
        }
        if group == "general" {
            list = list.child(self.connected_clients(c, cx));
        }
        if group == "remote_hosts" {
            list = list.child(Self::list_group(c).child(Self::list_button(
                "connect-host",
                "Connect Host…",
                c,
                cx,
                |view, cx| {
                    view.with_workspace(cx, |workspace, window, cx| {
                        window.activate_window();
                        workspace.act("client.host.connect", &serde_json::Value::Null, window, cx);
                    });
                },
            )));
            list = list.child(self.agent_status_row(c, cx)).child(
                Self::section("Install Rex on Other Devices").child(
                    Self::list_group(c)
                        .child(Self::list_button(
                            "server-guide",
                            "Server Installation Guide",
                            c,
                            cx,
                            |_, cx| {
                                cx.open_url("https://www.superlogical.com/rex/docs/installation")
                            },
                        ))
                        .child(Self::list_button(
                            "ios-app-store",
                            "Get Rex for iPhone or iPad",
                            c,
                            cx,
                            |_, cx| cx.open_url(crate::workspace::pairing::APP_STORE),
                        ))
                        .child(Self::value_row(
                            "App Store QR Code",
                            crate::workspace::pairing::app_store_qr(),
                        ))
                        .child(Self::list_button(
                            "open-pairing-setup",
                            "Pair a Device…",
                            c,
                            cx,
                            |view, cx| {
                                if let Err(error) = crate::workspace::pairing::open(
                                    view.server.target.socket.clone(),
                                    cx,
                                ) {
                                    view.error = Some(error.to_string());
                                    cx.notify();
                                }
                            },
                        )),
                ),
            );
        }
        list
    }

    fn choose_default_folder(cx: &mut Context<Self>) {
        let chooser = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose Folder".into()),
        });
        cx.spawn(async move |view, cx| {
            let result: Result<_> = async {
                let path = chooser.await??.and_then(|mut paths| paths.pop());
                path.map(|path| {
                    path.into_os_string()
                        .into_string()
                        .ok()
                        .context("Folder path must be UTF-8")
                })
                .transpose()
            }
            .await;
            let _ = view.update(cx, |settings, cx| match result {
                Ok(Some(path)) => settings.change(
                    Change::Option(options::terminal::DEFAULT_FOLDER, path.into()),
                    cx,
                ),
                Ok(None) => {}
                Err(error) => {
                    settings.error = Some(format!("Couldn’t select default folder. {error:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn option_row(
        &self,
        spec: &'static crate::settings::options::Spec,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        use crate::settings::options::appearance::{BRIGHTNESS, SATURATION};
        if matches!(spec.id, BRIGHTNESS | SATURATION) && !c.backdrop_color_supported {
            let row = Self::value_row(spec.title, "Unavailable on this display")
                .id(spec.title)
                .opacity(0.45);
            return self.position_preference_row(spec.title, row, cx);
        }
        if matches!(spec.kind, crate::settings::options::Kind::Bool(_))
            && (!controls::material_enabled(
                spec.id,
                prefs.text(crate::settings::options::appearance::STYLE),
            ) || (spec.id == crate::settings::options::appearance::TINT && !c.tint_enabled)
                || (spec.id == crate::settings::options::appearance::BLUR && !c.blur_supported))
        {
            let row = Self::value_row(spec.title, Self::switch(prefs.flag(spec.id), c))
                .id(spec.title)
                .opacity(0.45);
            return self.position_preference_row(spec.title, row, cx);
        }
        let row = match spec.kind {
            crate::settings::options::Kind::Bool(_) => {
                Self::toggle(spec.title, prefs.flag(spec.id), c, cx, move |enabled| {
                    Change::Option(spec.id, enabled.into())
                })
            }
            crate::settings::options::Kind::Integer(min, max, default)
                if controls::uses_slider(spec) =>
            {
                self.integer_slider(
                    spec,
                    [min, max, default],
                    prefs.value(spec.id).as_i64().unwrap_or(default),
                    c,
                    cx,
                )
            }
            crate::settings::options::Kind::Integer(min, max, _) => {
                let value = prefs.value(spec.id).as_i64().unwrap_or(min);
                Self::stepper(
                    spec.title,
                    value.to_string(),
                    [value > min, value < max],
                    c,
                    cx,
                    move |increment| {
                        Change::Option(
                            spec.id,
                            (if increment { value + 1 } else { value - 1 }).into(),
                        )
                    },
                )
            }
            _ => return self.preference_row(Edit::Option(spec), prefs, c, cx),
        };
        self.position_preference_row(spec.title, row, cx)
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.custom_delete_key(event, window, cx)
            || self.layout_dialog_key(event, window, cx)
            || self.handle_recording(event, window, cx)
            || self.preference_key(event, window, cx)
        {
            return;
        }
        let stroke = &event.keystroke;
        if stroke.key == "f" && (stroke.modifiers.control || stroke.modifiers.platform) {
            self.focus_settings_search(window, cx);
        } else if stroke.key == "escape" && self.search.is_some() {
            self.close_settings_search(window, cx);
        } else if stroke.key == "escape" && self.page == Page::PluginInspector {
            self.go_back(window, cx);
        } else if stroke.modifiers.platform && stroke.key == "w" {
            window.remove_window();
        } else if stroke.key == "tab"
            && !stroke.modifiers.platform
            && !stroke.modifiers.control
            && !stroke.modifiers.alt
        {
            if stroke.modifiers.shift {
                window.focus_prev();
            } else {
                window.focus_next();
            }
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn button(
        id: impl Into<SharedString>,
        content: impl IntoElement,
        selected: bool,
        colors: Colors,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        let fill = if selected {
            colors.selected
        } else {
            colors.hover
        };
        let border = if selected { colors.accent } else { fill };
        div()
            .id(id.into())
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .px(px(10.))
            .min_h(px(32.))
            .rounded(px(7.))
            .bg(rgb(fill))
            .border_2()
            .border_color(rgb(border))
            .cursor_pointer()
            .tab_index(0)
            .focus(move |s| s.border_color(rgb(colors.accent)))
            .hover(move |s| s.bg(rgb(colors.selected)))
            .on_click(cx.listener(move |view, _, _, cx| on_click(view, cx)))
            .child(content)
    }

    fn heading(title: &'static str) -> Div {
        div()
            .text_size(px(15.))
            .font_weight(FontWeight::BOLD)
            .child(title)
    }

    fn section(title: &'static str) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .child(Self::heading(title))
    }

    fn group(c: Colors) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .bg(rgb(c.field))
            .rounded(px(12.))
    }

    fn list_group(c: Colors) -> SettingsRows {
        SettingsRows {
            surface: div().flex().flex_col().rounded(px(12.)).bg(rgb(c.field)),
            divider: c.line,
            has_rows: false,
        }
    }

    fn value_row(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .w_full()
            .px(px(14.))
            .py(px(6.))
            .min_h(px(48.))
            .child(div().flex_1().min_w_0().child(label.into()))
            .child(control)
    }

    fn list_button(
        id: impl Into<SharedString>,
        content: impl IntoElement,
        c: Colors,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        Self::list_button_style(id, content, c)
            .tab_index(0)
            .on_click(cx.listener(move |view, _, _, cx| on_click(view, cx)))
    }

    fn list_button_style(
        id: impl Into<SharedString>,
        content: impl IntoElement,
        c: Colors,
    ) -> gpui::Stateful<Div> {
        div()
            .id(id.into())
            .flex()
            .items_center()
            .justify_start()
            .gap(px(6.))
            .min_h(px(46.))
            .px(px(14.))
            .rounded(px(12.))
            .bg(gpui::transparent_black())
            .border_2()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .focus(move |s| s.border_color(rgb(c.accent)))
            .hover(move |s| s.bg(rgb(c.hover)))
            .child(content)
    }

    fn radio(selected: bool, c: Colors) -> Div {
        div()
            .size(px(18.))
            .flex_shrink_0()
            .rounded_full()
            .border_2()
            .border_color(rgb(if selected { c.accent } else { c.muted }))
            .flex()
            .items_center()
            .justify_center()
            .when(selected, |circle| {
                circle
                    .bg(rgb(c.accent))
                    .child(div().size(px(7.)).rounded_full().bg(rgb(0xffffff)))
            })
    }

    fn switch(enabled: bool, c: Colors) -> Div {
        div()
            .w(px(44.))
            .h(px(25.))
            .flex_shrink_0()
            .p(px(3.))
            .rounded_full()
            .bg(rgb(if enabled { c.accent } else { c.line }))
            .flex()
            .items_center()
            .when(enabled, |track| track.justify_end())
            .child(div().size(px(19.)).rounded_full().bg(rgb(0xffffff)))
    }

    fn scheme(&self, prefs: &Preferences, c: Colors, cx: &mut Context<Self>) -> Div {
        let mut choices = div().flex().gap(px(8.));
        for (label, mode) in [
            ("Auto", Appearance::System),
            ("Light", Appearance::Light),
            ("Dark", Appearance::Dark),
        ] {
            let (sidebar, surface, ink) = match mode {
                Appearance::System => (0xe6e6e9, 0x25252a, 0xa5a5ac),
                Appearance::Light => (0xe3e3e8, 0xfafafa, 0x898990),
                Appearance::Dark => (0x414147, 0x25252a, 0xa5a5ac),
            };
            let preview = div()
                .flex()
                .h(px(44.))
                .w(px(74.))
                .border_1()
                .rounded(px(4.))
                .overflow_hidden()
                .border_color(rgb(c.line))
                .child(div().w(px(20.)).h_full().bg(rgb(sidebar)))
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .bg(rgb(surface))
                        .p(px(7.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(div().w(px(26.)).h(px(3.)).rounded_full().bg(rgb(ink)))
                        .child(div().w(px(16.)).h(px(3.)).rounded_full().bg(rgb(ink))),
                );
            choices = choices.child(
                Self::button(
                    label,
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(7.))
                        .child(preview)
                        .child(label),
                    prefs.appearance == mode,
                    c,
                    cx,
                    move |view, cx| {
                        view.change(Change::Appearance(mode, cx.window_appearance()), cx)
                    },
                )
                .px(px(2.))
                .py(px(10.))
                .flex_1(),
            );
        }
        Self::section("Color Scheme").child(Self::group(c).child(choices))
    }

    fn toggle(
        title: &'static str,
        enabled: bool,
        c: Colors,
        cx: &mut Context<Self>,
        change: impl Fn(bool) -> Change + 'static,
    ) -> gpui::Stateful<Div> {
        let row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(div().flex_1().min_w_0().child(title))
            .child(Self::switch(enabled, c));
        Self::list_button(title, row, c, cx, move |view, cx| {
            view.change(change(!enabled), cx)
        })
    }

    fn themes(
        &self,
        current: std::sync::Arc<theme::Theme>,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let dark = current.dark;
        let editable = current.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(self.position_preference_row(
                "Color Scheme",
                self.scheme(prefs, c, cx).id("color-scheme"),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(Self::button(
                        "edit-terminal-theme",
                        "Edit Theme",
                        false,
                        c,
                        cx,
                        move |view, cx| view.edit_theme(&editable, cx),
                    ))
                    .child(Self::button(
                        "import-terminal-theme",
                        "Import Theme…",
                        false,
                        c,
                        cx,
                        |_, cx| {
                            Self::import_terminal_theme(cx);
                        },
                    ))
                    .child(Self::button(
                        "export-terminal-theme",
                        "Export Theme…",
                        false,
                        c,
                        cx,
                        move |_, cx| {
                            Self::export_terminal_theme(current.clone(), cx);
                        },
                    )),
            )
            .child(
                Self::section("Theme").child(
                    Self::list_group(c)
                        .child(self.preference_row(Edit::Theme(dark), prefs, c, cx))
                        .child(self.position_preference_row(
                            EXTENDED_PALETTE_LABEL,
                            Self::toggle(
                                EXTENDED_PALETTE_LABEL,
                                prefs.extended_palette(dark),
                                c,
                                cx,
                                move |enabled| Change::ExtendedPalette { dark, enabled },
                            ),
                            cx,
                        )),
                ),
            )
            .child(self.appearance_options(prefs, c, cx))
    }

    fn import_terminal_theme(cx: &mut Context<Self>) {
        let chooser = cx.prompt_for_paths(theme::import::picker_options());
        cx.spawn(async move |view, cx| {
            let outcome: Result<_> = async {
                let Some(path) = chooser.await??.and_then(|mut paths| paths.pop()) else {
                    return Ok(None);
                };
                cx.background_spawn(async move { theme::import::from_path(&path, None) })
                    .await
                    .map(Some)
            }
            .await;
            let _ = view.update(cx, |settings, cx| match outcome {
                Ok(Some(theme)) => settings.change(
                    Change::ImportedTheme {
                        dark: theme.dark,
                        name: theme.id.clone(),
                    },
                    cx,
                ),
                Ok(None) => {}
                Err(error) => {
                    settings.error = Some(format!("Couldn’t import theme. {error:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn export_terminal_theme(theme: std::sync::Arc<theme::Theme>, cx: &mut Context<Self>) {
        let home = std::env::var_os("HOME")
            .map_or_else(|| std::path::PathBuf::from("/"), std::path::PathBuf::from);
        let chooser = cx.prompt_for_new_path(&home, Some(&format!("{}.conf", theme.id)));
        cx.spawn(async move |view, cx| {
            let outcome: Result<()> = async {
                if let Some(path) = chooser.await?? {
                    cx.background_spawn(
                        async move { theme::import::export_ghostty(&path, &theme) },
                    )
                    .await?;
                }
                Ok(())
            }
            .await;
            let _ = view.update(cx, |settings, cx| {
                settings.error = outcome
                    .err()
                    .map(|error| format!("Couldn’t export theme. {error:#}"));
                cx.notify();
            });
        })
        .detach();
    }

    fn selection_preview(prefs: &Preferences, theme: &theme::Theme) -> Div {
        use options::terminal::{
            KEEP_CELL_BG, KEEP_CELL_FG, SELECTION_BG, SELECTION_FG, SelectionColor,
        };
        let (bg, fg) = theme.selection();
        let fg = SelectionColor::read(prefs, KEEP_CELL_FG, SELECTION_FG).override_for(fg);
        let bg = SelectionColor::read(prefs, KEEP_CELL_BG, SELECTION_BG).override_for(bg);
        div()
            .flex()
            .items_center()
            .justify_between()
            .px(px(14.))
            .py(px(10.))
            .child("Selection Preview")
            .child(
                div().flex().rounded(px(5.)).overflow_hidden().children(
                    [
                        ("git ", theme.palette_color(2), theme.background_color()),
                        ("status", theme.palette_color(4), theme.background_color()),
                        (" OK ", theme.background_color(), theme.palette_color(2)),
                    ]
                    .map(|(label, text, surface)| {
                        div()
                            .py(px(3.))
                            .px(px(2.))
                            .bg(rgb(bg.unwrap_or(surface)))
                            .text_color(rgb(fg.unwrap_or(text)))
                            .child(label)
                    }),
                ),
            )
    }

    fn theme_preview(theme: &theme::Theme, selected: Option<bool>, c: Colors) -> Div {
        let mut swatches = div().flex().items_center().gap(px(3.));
        for color in theme.preview_colors() {
            swatches = swatches.child(div().size(px(10.)).rounded_full().bg(rgb(color)));
        }
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .when_some(selected, |row, selected| {
                row.child(Self::radio(selected, c))
            })
            .child(
                div()
                    .w(px(20.))
                    .h(px(15.))
                    .flex_shrink_0()
                    .rounded(px(3.))
                    .bg(rgb(theme.background_color()))
                    .border_1()
                    .border_color(rgb(c.line)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(theme.name.clone()),
            )
            .child(swatches)
    }

    fn terminal(&self, prefs: &Preferences, c: Colors, cx: &mut Context<Self>) -> Div {
        let size = prefs.font_size;
        let font_size_row = self.position_preference_row(
            "Font Size",
            Self::stepper(
                "Font Size",
                format!("{size} pt"),
                [size > 6., size < 96.],
                c,
                cx,
                move |increase| {
                    Change::FontSize(if increase {
                        (size + 1.).min(96.)
                    } else {
                        (size - 1.).max(6.)
                    })
                },
            ),
            cx,
        );
        let choose_font = self.preference_row(Edit::Font, prefs, c, cx);
        let mut cursor = Self::list_group(c)
            .child(self.preference_row(Edit::CursorStyle, prefs, c, cx))
            .child(self.position_preference_row(
                "Force cursor style",
                Self::toggle(
                    "Force cursor style",
                    prefs.force_cursor_shape,
                    c,
                    cx,
                    Change::ForceCursorShape,
                ),
                cx,
            ))
            .child(self.preference_row(Edit::BlinkSpeed, prefs, c, cx));
        if prefs.cursor_blink == BlinkSpeed::Custom {
            let ms = prefs.cursor_interval_ms;
            let interval = Self::stepper(
                "Blink Interval",
                format!("{ms} ms"),
                [ms > 1, ms < 60_000],
                c,
                cx,
                move |increase| {
                    Change::CursorInterval(if increase {
                        (ms + 50).min(60_000)
                    } else {
                        ms.saturating_sub(50).max(1)
                    })
                },
            );
            cursor = cursor.child(self.position_preference_row("Blink Interval", interval, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(26.))
            .child(
                Self::section("Typography")
                    .child(Self::list_group(c).child(choose_font).child(font_size_row)),
            )
            .child(Self::section("Cursor").child(cursor))
            .when(!prefs.trusted_links.is_empty(), |view| {
                let mut links = Self::list_group(c);
                for (i, url) in prefs.trusted_links.iter().enumerate() {
                    let target = url.clone();
                    let remove = list_action_button(format!("forget-link-{i}"), "Remove", c)
                        .on_click(cx.listener(move |settings, _, _, cx| {
                            settings.change(
                                Change::TrustedLink {
                                    url: target.clone(),
                                    allow: false,
                                },
                                cx,
                            );
                        }));
                    links = links.child(Self::value_row(url.clone(), remove));
                }
                view.child(Self::section("Trusted Links").child(links))
            })
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prefs = self.preferences.clone();
        let dark = theme::current(window, cx).dark;
        let c = Colors::appearance(window, cx);
        crate::config::theme::appearance::apply_backdrop_color(window, &prefs);
        let corner_radius = crate::workspace::workspace_ui::window_corner_radius(window);
        let material = if corner_radius > px(0.) {
            gpui::WindowBackgroundAppearance::Transparent
        } else {
            gpui::WindowBackgroundAppearance::Opaque
        };
        if self.background_appearance != Some(material) {
            window.set_background_appearance(material);
            self.background_appearance = Some(material);
        }
        self.publish_accessibility(window, &prefs, cx);
        let width = window.viewport_size().width;
        let compact = width < px(720.);
        let sidebar_width = if compact {
            px(if self.search.is_some() { 182. } else { 56. })
        } else {
            (width * 0.235).clamp(px(180.), px(272.))
        };
        let nav = self
            .navigation_sidebar(
                sidebar_width,
                compact && self.search.is_none(),
                &prefs,
                c,
                cx,
            )
            .rounded_l(corner_radius);
        let header = self.settings_titlebar(c, window, cx);
        let body = match self.page {
            Page::Interface => self.interface(&prefs, c, cx),
            Page::Appearance => self.themes(theme::current(window, cx), &prefs, c, cx),
            Page::ThemeEditor => self.theme_editor_panel(&prefs, dark, c, cx),
            Page::Terminal => self
                .terminal(&prefs, c, cx)
                .child(self.options_list("terminal", window, &prefs, c, cx)),
            Page::Section("developer") => self
                .options_list("developer", window, &prefs, c, cx)
                .child(self.device_audio_panel(&prefs, c, cx)),
            Page::Section("server") => self.server_panel(c, cx),
            Page::ServerVersions => self.server_release_panel(&prefs, c, cx),
            Page::Section("general") => self
                .options_list("general", window, &prefs, c, cx)
                .child(self.skills_panel(&prefs, c, cx))
                .child(self.client_update_panel(c, cx)),
            Page::Section("notifications") => self
                .options_list("notifications", window, &prefs, c, cx)
                .child(self.notification_service_panel(c, cx)),
            Page::Section("integrations") => self.integrations_panel(c, cx),
            Page::Section(group) => self.options_list(group, window, &prefs, c, cx),
            Page::Plugins => self.plugins_panel(c, cx),
            Page::PluginInspector => {
                self.plugin_inspector_panel(width - sidebar_width - px(48.), c, cx)
            }
            Page::Shortcuts => self.shortlist(&prefs, c, window, cx),
            Page::Layouts if self.layout_editor_open() => {
                self.layout_editor_panel(width - sidebar_width - px(48.), c, cx)
            }
            Page::Layouts => self.layouts_panel(c, cx),
            Page::CustomActions => self.custom_action_panel(c, cx),
            Page::CustomActionEditor => self.custom_editor_panel(&prefs, c, cx),
        };
        let editing_layout = self.layout_editor_open();
        let max_width = if editing_layout || self.page == Page::PluginInspector {
            px(1016.)
        } else if matches!(self.page, Page::ThemeEditor | Page::Shortcuts) {
            px(740.)
        } else {
            px(576.)
        };
        let mut column = div().w_full().max_w(max_width).min_w_0().child(body);
        if !editing_layout
            && self.page != Page::Shortcuts
            && let Some(error) = &self.error
        {
            column = column.child(
                div()
                    .pt(px(12.))
                    .text_color(rgb(if dark { 0xffafa5 } else { 0x9e2b20 }))
                    .child(error.clone()),
            );
        }
        let content = div()
            .id("settings-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(
                &self
                    .layout_editor_scroll()
                    .unwrap_or_else(|| self.scroll.clone()),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .px(px(if compact { 16. } else { 24. }))
                    .pt(px(24.))
                    .pb(px(32.))
                    .child(column),
            );
        div()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .tab_group()
            .capture_any_mouse_down(cx.listener(
                |view, event: &gpui::MouseDownEvent, window, cx| {
                    if event.button == gpui::MouseButton::Navigate(gpui::NavigationDirection::Back)
                    {
                        view.go_back(window, cx);
                    } else if event.button == gpui::MouseButton::Left {
                        view.finish_slider_drag(None, cx);
                    }
                },
            ))
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if view.shortcuts.record.is_none()
                    && event.keystroke.modifiers == gpui::Modifiers::alt()
                    && event.keystroke.key == "left"
                {
                    view.go_back(window, cx);
                }
            }))
            .on_key_down(cx.listener(Self::key_down))
            .flex()
            .rounded(corner_radius)
            .text_color(rgb(c.text))
            .text_size(px(14.))
            .child(nav)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(rgb(c.background))
                    .rounded_r(corner_radius)
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(content)
                    .children(self.layout_editor_footer(c, cx)),
            )
            .when(self.page == Page::ThemeEditor, |root| {
                root.child(self.picker_drag_tracker(cx))
            })
            .child(Self::slider_drag_tracker(cx))
            .children(crate::workspace::workspace_ui::window_resize_handles(
                window,
            ))
            .children(self.render_preference(c, dark, corner_radius, window, cx))
            .children(self.render_shortcut_record(&prefs, c, cx))
            .children(self.render_layout_dialog(c, cx))
            .children(self.render_custom_delete(c, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn general_app_icon_and_launch_settings_select_their_sidebar_page() {
        use crate::settings::options::desktop::{
            self, ICON_SELECTION, ICON_VISIBILITY, RESTORE_WINDOWS, SHOW_WINDOW,
        };
        let general = Page::Section("general");
        let rows: Vec<_> = crate::settings::options::all()
            .filter(|spec| spec.group() == general.navigation_group())
            .map(|spec| (spec.id, desktop::general_section(spec.id)))
            .collect();
        assert_eq!(general.title(), "General");
        assert_eq!(
            rows,
            [
                #[cfg(target_os = "linux")]
                (
                    crate::settings::options::general::CHECK_INTERVAL,
                    Some("Updates")
                ),
                (
                    crate::settings::options::general::CLIENT_LABEL,
                    Some("Client Info")
                ),
                (
                    crate::settings::options::general::REMOTE_CONTROL,
                    Some("Client Info")
                ),
                (crate::settings::options::general::AGENT_SKILL_ENABLED, None),
                (ICON_SELECTION, Some("App Icon")),
                (ICON_VISIBILITY, Some("App Icon")),
                #[cfg(target_os = "linux")]
                (desktop::OPEN_AT_LOGIN, Some("Launch")),
                (SHOW_WINDOW, Some("Launch")),
                (RESTORE_WINDOWS, Some("Launch"))
            ]
        );
        for (id, _) in rows {
            let page = Page::for_action(id).unwrap();
            assert_eq!(page, general);
            assert_eq!(page.navigation_group(), general.navigation_group());
            assert_ne!(page.navigation_group(), Page::Interface.navigation_group());
        }
    }

    #[test]
    fn every_declared_setting_action_opens_its_own_panel() {
        let request = crate::workspace::workspace_keys::default_keymap_request();
        let settings: Vec<_> = request["actions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|a| a["name"].as_str())
            .filter(|a| a.starts_with("client.setting."))
            .collect();
        assert!(settings.len() >= 5);
        for action in settings {
            assert!(Page::for_action(action).is_some(), "{action}");
        }
        assert_eq!(
            Page::for_action("client.setting.themes.dark.palette"),
            Some(Page::Appearance)
        );
    }
}
