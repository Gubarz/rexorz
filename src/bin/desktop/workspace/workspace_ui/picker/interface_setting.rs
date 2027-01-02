use super::*;
use rex_api::workspace::action::ActionOrigin;
use rex_config::options::MAX_PADDING;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::workspace::workspace_ui) enum InterfaceSetting {
    PaddingX,
    PaddingY,
    ExtendedLight,
    ExtendedDark,
    FocusFollowsMouse,
}

impl InterfaceSetting {
    fn action(self) -> &'static str {
        match self {
            Self::PaddingX => "client.setting.interface.pane_padding.horizontal",
            Self::PaddingY => "client.setting.interface.pane_padding.vertical",
            Self::ExtendedLight => "client.setting.themes.light.extended_palette",
            Self::ExtendedDark => "client.setting.themes.dark.extended_palette",
            Self::FocusFollowsMouse => "client.setting.interface.splits_focus.focus_follows_mouse",
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::PaddingX => "Horizontal Padding",
            Self::PaddingY => "Vertical Padding",
            Self::ExtendedLight => "Extended Light Theme Palette",
            Self::ExtendedDark => "Extended Dark Theme Palette",
            Self::FocusFollowsMouse => "Focus Follows Mouse",
        }
    }

    pub(super) fn is_padding(self) -> bool {
        matches!(self, Self::PaddingX | Self::PaddingY)
    }

    pub(super) fn choices(self) -> Vec<Choice> {
        if self.is_padding() {
            return Vec::new();
        }
        [("Enable", true), ("Disable", false)]
            .into_iter()
            .map(|(label, value)| Choice {
                action: self.action().into(),
                title: format!("{label} {}", self.title()),
                args: json!({"value":value}),
            })
            .collect()
    }
}

impl WorkspaceUi {
    pub(in crate::workspace::workspace_ui) fn perform_interface_setting(
        &mut self,
        action: &str,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use InterfaceSetting::*;
        let Some(setting) = [
            PaddingX,
            PaddingY,
            ExtendedLight,
            ExtendedDark,
            FocusFollowsMouse,
        ]
        .into_iter()
        .find(|setting| setting.action() == action) else {
            return false;
        };
        if !self.can_open_action_sheet(caller) {
            return true;
        }
        let prefs = cx.global::<Preferences>();
        let (initial, enabled) = match setting {
            PaddingX => (prefs.window.padding_x.to_string(), true),
            PaddingY => (prefs.window.padding_y.to_string(), true),
            ExtendedLight => (String::new(), prefs.themes.extended_light_palette),
            ExtendedDark => (String::new(), prefs.themes.extended_dark_palette),
            FocusFollowsMouse => (String::new(), prefs.window.focus_follows_mouse),
        };
        self.open_sheet(Sheet::InterfaceSetting(setting), initial, window, cx);
        if !enabled
            && let Some(picker) = self
                .picker
                .as_mut()
                .filter(|p| p.kind == Sheet::InterfaceSetting(setting))
        {
            picker.chosen = 1;
        }
        true
    }

    pub(super) fn submit_padding(
        &mut self,
        setting: InterfaceSetting,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(points) = value
            .parse::<u16>()
            .ok()
            .filter(|points| *points <= MAX_PADDING)
        else {
            return;
        };
        self.close_sheet(window, cx);
        self.perform(
            Invocation::local(
                setting.action(),
                &json!({"value":points}),
                ActionOrigin::Palette,
            ),
            window,
            cx,
        );
    }
}
