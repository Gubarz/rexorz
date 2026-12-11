use super::{args, chord_strings, items, overrides, validate_keys, workspace_keys};
use anyhow::{Context, Result, ensure};
use gpui::{App, ClipboardItem};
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

fn export(overrides: &Value) -> Result<String> {
    let mut text = String::new();
    let mut copy_mode = false;
    for layer in items(overrides) {
        for (name, field) in [("unbind", "removals"), ("bind", "bindings")] {
            for binding in items(&layer[field]) {
                let keys = chord_strings(binding);
                validate_keys(&keys)?;
                let mut key = keys.join(">");
                if let Some(mode) = binding["mode"].as_str().filter(|s| !s.is_empty()) {
                    if mode == workspace_keys::COPY_MODE && !copy_mode {
                        writeln!(text, "rex.mode({}, {{ exclusive = true }})", quote(mode))?;
                        copy_mode = true;
                    }
                    key = format!("{mode}/{key}");
                }
                let action = binding["action"]
                    .as_str()
                    .context("Missing shortcut action")?;
                write!(text, "rex.{name}({}, {}", quote(&key), quote(action))?;
                let arguments = args(&binding["args"]);
                if name == "bind" && !arguments.is_null() {
                    write!(text, ", {}", literal(arguments)?)?;
                }
                text.push_str(")\n");
            }
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exports_only_changes_in_application_order() -> Result<()> {
        let layer = json!([{
            "removals":[{"mode":"copy_mode","keys":["b"],"action":"pane.copy_mode.motion"}],
            "bindings":[
                {"mode":"copy_mode","keys":["g","b"],"action":"pane.copy_mode.motion","args":{"count":2}},
                {"keys":["ctrl+t"],"action":"pane.send_key","args":{"key":"a\"b\\c\nβ\u{1}2"}},
                {"keys":["ctrl+e"],"action":"client.settings"}
            ]
        }]);
        assert_eq!(
            export(&layer)?,
            concat!(
                "rex.mode(\"copy_mode\", { exclusive = true })\n",
                "rex.unbind(\"copy_mode/b\", \"pane.copy_mode.motion\")\n",
                "rex.bind(\"copy_mode/g>b\", \"pane.copy_mode.motion\", { [\"count\"] = 2 })\n",
                "rex.bind(\"ctrl+t\", \"pane.send_key\", { [\"key\"] = \"a\\\"b\\\\c\\nβ\\0012\" })\n",
                "rex.bind(\"ctrl+e\", \"client.settings\")\n",
            )
        );
        assert_eq!(export(&json!([]))?, "");
        assert_eq!(
            literal(&json!({"end":[true,-2,"x"]}))?,
            r#"{ ["end"] = { true, -2, "x" } }"#
        );
        Ok(())
    }
}
