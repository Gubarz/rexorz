use gpui::Keystroke;
use rex_keys::{KeyEvent, Modifiers};

pub(crate) fn modifiers(mods: gpui::Modifiers) -> Modifiers {
    Modifiers {
        control: mods.control,
        alt: mods.alt,
        shift: mods.shift,
        platform: mods.platform,
        function: mods.function,
    }
}

pub(crate) fn event(stroke: &Keystroke, shift: bool, us_layout: bool) -> KeyEvent<'_> {
    let mut modifiers = modifiers(stroke.modifiers);
    modifiers.shift |= shift;
    KeyEvent {
        key: &stroke.key,
        modifiers,
        is_keypad: stroke.is_keypad,
        xkb_key_name: stroke.xkb_key_name,
        us_layout,
    }
}
