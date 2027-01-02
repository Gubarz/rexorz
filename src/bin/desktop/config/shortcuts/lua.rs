use super::{overrides, validate_keys};
use crate::action_catalog::COPY_MODE;
use anyhow::{Context, Result, ensure};
use gpui::{App, ClipboardItem};
use rex_api::workspace::keymap::{KeymapLayer, shortcut_args};
use serde_json::Value;
use std::fmt::Write;

pub(crate) fn copy_as_lua(cx: &mut App) -> Result<()> {
    let text = export(&overrides(cx))?;
    ensure!(!text.is_empty(), "No shortcut changes to copy.");
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    Ok(())
}

fn quote(value: &str) -> String {
    let mut text = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            '\0'..='\x1f' | '\x7f' => text.push_str(&format!("\\{:03}", c as u8)),
            _ => text.push(c),
        }
    }
    text.push('"');
    text
}

fn literal(value: &Value) -> Result<String> {
    let fields = match value {
        Value::Null => anyhow::bail!("Lua tables cannot preserve null shortcut arguments."),
        Value::Bool(_) | Value::Number(_) => return Ok(value.to_string()),
        Value::String(s) => return Ok(quote(s)),
        Value::Array(array) => array.iter().map(literal).collect::<Result<Vec<_>>>()?,
        Value::Object(object) => object
            .iter()
            .map(|(key, value)| Ok(format!("[{}] = {}", quote(key), literal(value)?)))
            .collect::<Result<Vec<_>>>()?,
    };
    Ok(format!("{{ {} }}", fields.join(", ")))
}

fn export(overrides: &[KeymapLayer]) -> Result<String> {
    let mut text = String::new();
    let mut copy_mode = false;
    let mut shortcut = |text: &mut String, keys: &[String], mode: Option<&str>| -> Result<String> {
        validate_keys(keys)?;
        let mut key = keys.join(">");
        if let Some(mode) = mode.filter(|s| !s.is_empty()) {
            if mode == COPY_MODE && !copy_mode {
                writeln!(text, "rex.mode({}, {{ exclusive = true }})", quote(mode))?;
                copy_mode = true;
            }
            key = format!("{mode}/{key}");
        }
        Ok(quote(&key))
    };
    for layer in overrides {
        for removal in &layer.removals {
            let key = shortcut(&mut text, &removal.keys, removal.mode.as_deref())?;
            let action = removal
                .action
                .as_deref()
                .context("Missing shortcut action")?;
            writeln!(text, "rex.unbind({key}, {})", quote(action))?;
        }
        for binding in &layer.bindings {
            let key = shortcut(&mut text, &binding.keys, binding.mode.as_deref())?;
            write!(text, "rex.bind({key}, {}", quote(&binding.action))?;
            let arguments = shortcut_args(&binding.args);
            if !arguments.is_null() {
                write!(text, ", {}", literal(arguments)?)?;
            }
            text.push_str(")\n");
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rex_api::workspace::keymap::KeyBinding;
    use serde_json::json;

    #[test]
    fn exports_only_changes_in_application_order() -> Result<()> {
        let mut remove = KeyBinding::new("pane.copy_mode.motion", ["b"]);
        remove.mode = Some("copy_mode".into());
        let mut motion = KeyBinding::new("pane.copy_mode.motion", ["g", "b"]);
        motion.mode = Some("copy_mode".into());
        motion.args = json!({"count":2});
        let mut send = KeyBinding::new("pane.send_key", ["ctrl+t"]);
        send.args = json!({"key":"a\"b\\c\nβ\u{1}2"});
        let mut layer = KeymapLayer {
            name: "recorded-shortcuts".into(),
            removals: vec![remove.into()],
            bindings: vec![motion, send, KeyBinding::new("client.settings", ["ctrl+e"])],
            ..Default::default()
        };
        assert_eq!(
            export(std::slice::from_ref(&layer))?,
            concat!(
                "rex.mode(\"copy_mode\", { exclusive = true })\n",
                "rex.unbind(\"copy_mode/b\", \"pane.copy_mode.motion\")\n",
                "rex.bind(\"copy_mode/g>b\", \"pane.copy_mode.motion\", { [\"count\"] = 2 })\n",
                "rex.bind(\"ctrl+t\", \"pane.send_key\", { [\"key\"] = \"a\\\"b\\\\c\\nβ\\0012\" })\n",
                "rex.bind(\"ctrl+e\", \"client.settings\")\n",
            )
        );
        layer.removals[0].action = None;
        assert!(matches!(export(&[layer]), Err(e) if e.to_string() == "Missing shortcut action"));
        assert_eq!(export(&[])?, "");
        assert_eq!(
            literal(&json!({"end":[true,-2,"x"]}))?,
            r#"{ ["end"] = { true, -2, "x" } }"#
        );
        Ok(())
    }
}
