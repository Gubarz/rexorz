use rex_api::workspace::keymap::ClientKeymap;
use serde_json::{from_value, json, to_value};

#[test]
fn malformed_bindings_neither_hide_siblings_nor_shorten_chords() -> serde_json::Result<()> {
    let map: ClientKeymap = from_value(json!({"bindings": [
        {"keys":["ctrl+f"], "action":"files.filter", "block_type":"files"},
        {"keys":["ctrl+b", 7], "action":"pane.close"},
        {"keys":null, "action":"pane.zoom"},
        {"keys":["ctrl+f"], "action":"client.find.open"}
    ]}))?;
    let actions: Vec<_> = map.bindings.iter().map(|b| b.action.as_str()).collect();
    assert_eq!(actions, ["files.filter", "client.find.open"]);
    assert_eq!(map.bindings[0].block_type.as_deref(), Some("files"));
    assert_eq!(map.bindings[1].keys, ["ctrl+f"]);
    Ok(())
}

#[test]
fn absent_or_null_lists_leave_other_keymap_data_usable() -> serde_json::Result<()> {
    for reply in [
        json!({"actions":[{"name":"pane.zoom"}]}),
        json!({"actions":[{"name":"pane.zoom","keys":null}],
               "bindings":null,"modes":null,"diagnostics":null}),
    ] {
        let map: ClientKeymap = from_value(reply)?;
        assert!(map.bindings.is_empty() && map.modes.is_empty() && map.diagnostics.is_empty());
        assert_eq!(map.actions[0].name, "pane.zoom");
        assert!(map.actions[0].keys.is_empty());
    }
    Ok(())
}

#[test]
fn shortcut_exports_keep_effective_keys_arguments_and_extensions() -> serde_json::Result<()> {
    let binding = json!({"action":"client.tab.goto","keys":["ctrl+b","2"],
                         "args":{"index":2},"extension":{"priority":5}});
    let action = json!({"name":"viewer.open","extension":{"category":"future"},
                        "keys":[{"key":"G","args":{"view":"hex"},"future_flags":[1,2]}]});
    let map: ClientKeymap = from_value(json!({"bindings":[binding],"actions":[action]}))?;
    // The server advertises the viewer key only on the action, outside explicit bindings.
    let key = &map.actions[0].keys[0];
    assert_eq!(key.key, "G");
    assert_eq!(key.args, json!({"view":"hex"}));
    assert_eq!(to_value(&map.bindings[0])?, binding);
    assert_eq!(to_value(&map.actions[0])?, action);
    Ok(())
}
