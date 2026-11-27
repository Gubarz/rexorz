use super::*;
use crate::preferences::MAX_PADDING;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::workspace_ui) enum InterfaceSetting {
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

    fn change(self, value: &Value) -> Result<Change, String> {
        if self.is_padding() {
            let points = value
                .as_u64()
                .filter(|n| *n <= u64::from(MAX_PADDING))
                .ok_or_else(|| format!("Enter a whole number of points from 0 to {MAX_PADDING}"))?;
            return Ok(Change::Padding {
                vertical: self == Self::PaddingY,
                points: points as u16,
            });
        }
        let enabled = value
            .as_bool()
            .ok_or_else(|| "value must be true or false".to_owned())?;
        Ok(match self {
            Self::FocusFollowsMouse => Change::FocusFollowsMouse(enabled),
            _ => Change::ExtendedPalette {
                dark: self == Self::ExtendedDark,
                enabled,
            },
        })
    }
}

impl WorkspaceUi {
    pub(in crate::workspace_ui) fn perform_interface_setting(
        &mut self,
        action: &str,
        args: &Value,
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
        if let Some(value) = args.get("value") {
            let outcome = setting
                .change(value)
                .map_err(|message| ("bad_request", message))
                .and_then(|change| {
                    self.write_preference(change, cx)
                        .map_err(|error| ("failed", format!("{error:#}")))
                });
            if let Err((code, error)) = outcome {
                if let (Some(request), Some(commands)) =
                    (self.external_call.take(), self.commands.as_ref())
                {
                    let _ = commands.reply_perform(request.call_id, Err((code, &error)));
                }
                self.notice = Some(error);
                cx.notify();
            }
        } else {
            let prefs = cx.global::<Preferences>();
            let (initial, enabled) = match setting {
                PaddingX => (prefs.padding_x.to_string(), true),
                PaddingY => (prefs.padding_y.to_string(), true),
                ExtendedLight => (String::new(), prefs.extended_light_palette),
                ExtendedDark => (String::new(), prefs.extended_dark_palette),
                FocusFollowsMouse => (String::new(), prefs.focus_follows_mouse),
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
        self.perform_interface_setting(setting.action(), &json!({"value":points}), window, cx);
    }
}
