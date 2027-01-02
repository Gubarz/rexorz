use super::{automation, default_keymap_request};
use rex_config::options;
use std::collections::HashSet;

#[test]
fn advertised_actions_match_the_linux_column_in_the_mac_inventory() {
    let rows = include_str!("../../../../tests/fixtures/mac-parity.tsv");
    let mut documented = HashSet::new();
    let mut supported = HashSet::new();
    for row in rows.lines().skip(1) {
        let fields: Vec<_> = row.split('\t').collect();
        assert_eq!(fields.len(), 10, "{row}");
        if !matches!(fields[0], "action" | "linux-action") {
            continue;
        }
        let id = fields[3];
        assert!(documented.insert(id), "duplicate action {id}");
        assert!(
            matches!(
                fields[8],
                "layout"
                    | "terminal"
                    | "app-config"
                    | "appearance"
                    | "terminal-settings"
                    | "activity"
                    | "desktop"
                    | "hosts"
                    | "updates"
            ),
            "missing work package for {id}"
        );
        if fields[7] == "unavailable" {
            continue;
        }
        assert_eq!(fields[7], "registered", "unknown action status for {id}");
        supported.insert(id);
        let check = fields[9].split('#').next().unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(
            root.join(check).is_file(),
            "missing Linux check for {id}: {check}"
        );
    }
    let mut documented = supported;
    documented.insert("pane.download");
    documented.extend([
        crate::config::custom_actions::ACTION,
        "rexorz.settings.custom_actions",
        "client.host.open_in_new_window",
    ]);
    documented.insert(options::hosts::WARM_BACKGROUND_PANES);
    documented.insert(options::hosts::SUPERLOGICAL_NETWORKING);
    documented.insert("session.new.with_layout");
    documented.insert("session.layout.save_current");
    documented.insert("client.scratchpad.toggle");
    documented.insert("client.host.discover");
    documented.insert("client.host.listening_ports");
    documented.insert("client.browser.open");
    documented.insert("client.url.open");
    documented.insert("rexorz.browser.split");
    documented.insert("rexorz.block.split");
    documented.insert(options::appearance::SIDEBAR_STATE);
    documented.insert(options::appearance::UNDO_CLOSE_ENABLED);
    documented.insert(options::appearance::UNDO_CLOSE_SECONDS);
    documented.insert(options::general::AGENT_SKILL_ENABLED);
    documented.extend(options::FIELDS.iter().map(|spec| spec.id));
    documented.extend(automation::all().map(|(id, _, _)| id));
    let request = default_keymap_request();
    let advertised: HashSet<_> = request.actions.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        request.actions.len(),
        advertised.len(),
        "duplicate action registration"
    );
    assert_eq!(advertised, documented);
}

#[test]
fn automation_is_registered_after_commands_and_settings_but_hidden_from_shortcut_pickers() {
    use super::{
        action_title, automation_action, builtin_actions, declares_client_action,
        in_shortcut_settings, palette_settings,
    };
    use crate::config::preferences::Preferences;
    use rex_commands::Builtin;

    let actions = builtin_actions();
    let mut registered = actions.iter().map(|action| action.name.as_str());
    for expected in Builtin::ALL
        .iter()
        .map(|command| command.id())
        .chain(options::all().map(|spec| spec.id))
    {
        assert_eq!(registered.next(), Some(expected));
        assert!(!automation_action(expected));
    }
    let palette = palette_settings(&Preferences::default())
        .map(|spec| spec.id)
        .collect::<HashSet<_>>();
    assert!(palette.contains(options::appearance::SIDEBAR_STATE));
    for id in registered {
        assert!(automation_action(id), "{id}");
        assert!(!palette.contains(id), "{id}");
    }
    for action in actions {
        let id = action.name.as_str();
        assert!(declares_client_action(id));
        assert_eq!(action_title(id), action.title.as_deref());
        if automation_action(id) {
            assert!(!in_shortcut_settings(action), "{id}");
            assert_eq!(action.args["type"], "object", "{id}");
            assert_eq!(action.args["additionalProperties"], false, "{id}");
        }
    }
    assert!(!declares_client_action("client.shortcuts.unknown"));
    assert!(!automation_action("client.shortcuts.edit"));
}

#[test]
fn advertised_create_examples_pass_the_existing_domain_validation() -> anyhow::Result<()> {
    use super::action_declarations;
    use rex_api::workspace::{SessionLayoutTemplate, keymap::ClientKeymap};

    let keymap = ClientKeymap::default();
    let declarations = action_declarations(&keymap);
    let layout = &declarations["client.layout.create"].args;
    let template: SessionLayoutTemplate =
        serde_json::from_value(layout["examples"][0]["template"].clone())?;
    template.validate()?;

    let action = &declarations["client.custom_action.create"].args;
    let spec: crate::config::custom_actions::Spec =
        serde_json::from_value(action["examples"][0]["action"].clone())?;
    spec.validate()
}
