use super::RequestRejected;
use crate::Result;
use crate::error::{Context, ensure};
use serde::de::{MapAccess, SeqAccess, Visitor, value};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::fmt;

pub(crate) const FILE_BROWSER_SHORTCUTS: u64 = 65;
pub(crate) const BLOCK_ACTIONS: u64 = 77;
pub(crate) const SERVER_DIAGNOSTICS: u64 = 77;
pub(crate) const MAX: u64 = SERVER_DIAGNOSTICS;
pub(crate) const TIMED_UNDO_CLOSE: u64 = 33;
pub(crate) const TERMINAL_INPUT: u64 = 35;
pub(crate) const TERMINAL_FORMAT_AREA: u64 = 37;
pub(crate) const BLOCK_OWNERSHIP: u64 = 1;
pub(crate) const LISTENING_PORTS: u64 = 15;
pub(crate) const UNDO_CLOSE: u64 = 20;
pub(crate) const WINDOW_TRANSFER: u64 = 22;
pub(crate) const PROGRAM_RESUME: u64 = 24;
pub(crate) const IDEMPOTENT_CREATION: u64 = 26;
pub(crate) const SESSION_FORWARDING: u64 = 29;
pub(crate) const DEVICE_PAIRING: u64 = 30;
pub(crate) const TAILSCALE_OUTBOUND: u64 = 32;

pub(super) fn negotiated(welcome: &Value) -> Result<u64> {
    let revision = welcome
        .get("api_revision")
        .map(|value| value.as_u64().context("invalid Rex control API revision"))
        .transpose()?
        .unwrap_or_default();
    ensure!(
        revision <= MAX,
        "server negotiated Rex API revision {revision}, but the client supports 0–{MAX}"
    );
    Ok(revision)
}

pub(crate) fn require(revision: u64, minimum: u64, operation: &str) -> Result<()> {
    if revision < minimum {
        let reason = format!(
            "{operation} requires Rex API revision {minimum} (this connection uses {revision})"
        );
        return Err(RequestRejected::local("revision_too_low", &reason).into());
    }
    Ok(())
}

fn creation_method(method: &str) -> bool {
    matches!(
        method,
        "session.create"
            | "session.new_window"
            | "session.new_split"
            | "session.new_layer"
            | "session.new_block"
    )
}

/// Allocate once per operation. Plugin and workflow callers can supply their own key
/// when they need to repeat a call across connections.
pub(super) fn key_creation(revision: u64, method: &str, payload: &mut Value) -> bool {
    if revision < IDEMPOTENT_CREATION || !creation_method(method) {
        return false;
    }
    let Some(object) = payload.as_object_mut() else {
        return false;
    };
    let key = object
        .entry("idempotency_key")
        .or_insert_with(|| json!(uuid::Uuid::new_v4().to_string()));
    key.as_str()
        .is_some_and(|s| !s.is_empty() && s.len() <= 128)
}

fn layout_has_host(layout: &Value) -> bool {
    layout["block"]
        .get("host")
        .is_some_and(|host| !host.is_null())
        || layout.get("split").is_some_and(|split| {
            layout_has_host(&split["before"]) || layout_has_host(&split["after"])
        })
}

pub(crate) fn prepare(revision: u64, method: &str, payload: &mut Value) -> Result<()> {
    let minimum = match method {
        "client.action"
        | "server.config_reload"
        | "session.move"
        | "com.superlogical.terminal.pwd"
        | "com.superlogical.terminal.program_status" => 1,
        "session.own_block" | "session.disown_block" => BLOCK_OWNERSHIP,
        "server.stop" => 4,
        "server.diagnostics" => SERVER_DIAGNOSTICS,
        "com.superlogical.fs.shortcuts" => FILE_BROWSER_SHORTCUTS,
        "com.superlogical.fs.menu" => BLOCK_ACTIONS,
        "session.set_layer_state" => 9,
        "com.superlogical.terminal.upload_begin" => 11,
        "com.superlogical.terminal.download_begin" => 13,
        "com.superlogical.terminal.ports" => LISTENING_PORTS,
        "focus_history.reverse" => 19,
        "client.undo_close" => UNDO_CLOSE,
        "com.superlogical.terminal.input" => TERMINAL_INPUT,
        "com.superlogical.terminal.format" if payload["args"].get("area").is_some() => {
            TERMINAL_FORMAT_AREA
        }
        "server.tailscale.enable" if payload.get("outbound").is_some() => TAILSCALE_OUTBOUND,
        "session.transfer_window" => WINDOW_TRANSFER,
        "com.superlogical.terminal.program_resume_records" => PROGRAM_RESUME,
        "server.pairing.open"
        | "server.pairing.confirm"
        | "server.pairing.reject"
        | "server.pairing.close"
        | "server.pairing.remove" => DEVICE_PAIRING,
        _ => 0,
    };
    require(revision, minimum, method)?;
    if creation_method(method)
        && (layout_has_host(&payload["layout"])
            || payload.get("host").is_some_and(|host| !host.is_null())
            || payload["initial_windows"]
                .as_array()
                .is_some_and(|windows| windows.iter().any(|w| layout_has_host(&w["layout"]))))
    {
        require(revision, 45, "Running a block on another host")?;
    }
    if creation_method(method) && payload.get("idempotency_key").is_some() {
        require(revision, IDEMPOTENT_CREATION, "Idempotent creation")?;
    }
    if let Some(payload) = payload.as_object_mut() {
        match method {
            "session.bootstrap" if revision < 8 => {
                payload.remove("data_tickets");
            }
            "session.new_split" if revision == 0 => {
                if let Some(anchor) = payload.remove("anchor_id") {
                    if payload.contains_key("anchor_block_id") {
                        return Err(RequestRejected::local(
                            "bad_request",
                            "Specify one split anchor",
                        )
                        .into());
                    }
                    if anchor.as_str().is_some_and(|id| id.starts_with("split:")) {
                        require(revision, 1, "Splitting beside another split")?;
                    }
                    payload.insert("anchor_block_id".into(), anchor);
                }
            }
            "session.new_layer" | "session.float_block" | "session.resize_layer"
                if revision == 0 =>
            {
                if let Some(bounds) = payload.get_mut("bounds")
                    && let Some([x, y, w, h]) = bounds.as_array().map(Vec::as_slice)
                {
                    *bounds = json!({"x":x,"y":y,"w":w,"h":h});
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn deserialize_rect<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<[f32; 4], D::Error> {
    struct Rect;
    impl<'de> Visitor<'de> for Rect {
        type Value = [f32; 4];

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("four rectangle coordinates")
        }

        fn visit_seq<A: SeqAccess<'de>>(
            self,
            seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            Deserialize::deserialize(value::SeqAccessDeserializer::new(seq))
        }

        fn visit_map<A: MapAccess<'de>>(
            self,
            map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            #[derive(Deserialize)]
            struct Named {
                x: f32,
                y: f32,
                w: f32,
                h: f32,
            }
            let Named { x, y, w, h } = Named::deserialize(value::MapAccessDeserializer::new(map))?;
            Ok([x, y, w, h])
        }
    }
    deserializer.deserialize_any(Rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::LayoutNode;

    #[test]
    fn accepts_an_omitted_zero_and_all_explicit_revisions() -> Result<()> {
        assert_eq!(negotiated(&json!({}))?, 0);
        for revision in 0..=MAX {
            assert_eq!(negotiated(&json!({"api_revision":revision}))?, revision);
        }
        for invalid in [json!(null), json!("0"), json!(-1), json!(1.5)] {
            assert!(negotiated(&json!({"api_revision":invalid})).is_err());
        }
        let error = negotiated(&json!({"api_revision": MAX + 1})).unwrap_err();
        assert!(error.to_string().contains(&format!("supports 0–{MAX}")));
        Ok(())
    }

    #[test]
    fn rejects_features_below_their_api_revision() -> Result<()> {
        for (method, minimum) in [
            ("session.own_block", 1),
            ("session.move", 1),
            ("server.stop", 4),
            ("server.diagnostics", SERVER_DIAGNOSTICS),
            ("com.superlogical.fs.shortcuts", FILE_BROWSER_SHORTCUTS),
            ("com.superlogical.fs.menu", BLOCK_ACTIONS),
            ("session.set_layer_state", 9),
            ("com.superlogical.terminal.upload_begin", 11),
            ("com.superlogical.terminal.download_begin", 13),
            ("com.superlogical.terminal.ports", 15),
            ("focus_history.reverse", 19),
            ("client.undo_close", 20),
            ("com.superlogical.terminal.input", TERMINAL_INPUT),
            ("session.transfer_window", 22),
            ("com.superlogical.terminal.program_resume_records", 24),
            ("server.pairing.open", 30),
            ("server.pairing.confirm", 30),
            ("server.pairing.reject", 30),
            ("server.pairing.close", 30),
            ("server.pairing.remove", 30),
        ] {
            let mut payload = json!({});
            let error = prepare(minimum - 1, method, &mut payload).unwrap_err();
            assert_eq!(
                error.rejection().map(RequestRejected::code),
                Some("revision_too_low"),
                "{method}"
            );
            prepare(minimum, method, &mut payload)?;
            prepare(MAX, method, &mut payload)?;
        }
        Ok(())
    }

    #[test]
    fn remote_panes_require_host_support_in_every_layout_position() -> Result<()> {
        let leaf = json!({"block":{"flavor":"shell","host":"host:remote"}});
        let split = json!({"split":{"before":{"block":{"flavor":"shell"}},"after":leaf}});
        for (method, mut payload) in [
            (
                "session.new_block",
                json!({"host":"host:remote","flavor":"shell"}),
            ),
            ("session.new_split", json!({"layout":split})),
            ("session.new_layer", json!({"layout":leaf})),
            ("session.new_window", json!({"layout":leaf})),
            (
                "session.create",
                json!({"initial_windows":[{"layout":split}]}),
            ),
        ] {
            assert!(prepare(44, method, &mut payload).is_err(), "{method}");
            prepare(45, method, &mut payload)?;
        }
        prepare(
            44,
            "session.new_split",
            &mut json!({"layout":{"block":{"flavor":"shell"}}}),
        )?;
        Ok(())
    }

    #[test]
    fn only_supported_creation_methods_get_retry_keys() -> Result<()> {
        for method in [
            "session.create",
            "session.new_window",
            "session.new_split",
            "session.new_layer",
            "session.new_block",
        ] {
            let mut payload = json!({});
            assert!(!key_creation(25, method, &mut payload));
            assert_eq!(payload, json!({}));
            assert!(key_creation(26, method, &mut payload));
            let original = payload.clone();
            assert!(key_creation(26, method, &mut payload));
            assert_eq!(payload, original);
            let mut separate = json!({});
            key_creation(26, method, &mut separate);
            assert_ne!(payload["idempotency_key"], separate["idempotency_key"]);
            let mut caller_key = json!({"idempotency_key":"restore-window"});
            assert!(prepare(25, method, &mut caller_key).is_err());
            prepare(26, method, &mut caller_key)?;
            assert!(key_creation(26, method, &mut caller_key));
            assert_eq!(caller_key["idempotency_key"], "restore-window");
        }
        let mut payload = json!({});
        assert!(!key_creation(26, "session.destroy", &mut payload));
        assert_eq!(payload, json!({}));
        Ok(())
    }

    #[test]
    fn sends_wire_fields_supported_by_the_negotiated_revision() -> Result<()> {
        let mut split = json!({"anchor_id":"block:id","direction":"horizontal"});
        prepare(0, "session.new_split", &mut split)?;
        assert_eq!(
            split,
            json!({"anchor_block_id":"block:id","direction":"horizontal"})
        );
        let mut split = json!({"anchor_id":"split:id","direction":"horizontal"});
        assert!(prepare(0, "session.new_split", &mut split.clone()).is_err());
        prepare(24, "session.new_split", &mut split)?;
        assert_eq!(split["anchor_id"], "split:id");
        let mut bootstrap = json!({"event_scope":"all","data_tickets":true});
        prepare(8, "session.bootstrap", &mut bootstrap)?;
        assert_eq!(bootstrap["data_tickets"], true);
        prepare(7, "session.bootstrap", &mut bootstrap)?;
        assert_eq!(bootstrap, json!({"event_scope":"all"}));
        for method in [
            "session.new_layer",
            "session.float_block",
            "session.resize_layer",
        ] {
            let mut payload = json!({"bounds":[0.125,0.25,0.5,0.5]});
            prepare(24, method, &mut payload)?;
            assert_eq!(payload["bounds"], json!([0.125, 0.25, 0.5, 0.5]));
            prepare(0, method, &mut payload)?;
            assert_eq!(
                payload["bounds"],
                json!({"x":0.125,"y":0.25,"w":0.5,"h":0.5})
            );
        }
        Ok(())
    }

    #[test]
    fn both_wire_rectangles_produce_the_same_layout() -> Result<()> {
        let named: LayoutNode = serde_json::from_value(json!({
            "rect":{"x":0.125,"y":0.25,"w":0.5,"h":0.5},
            "block_id":"block:id","focused":true,
        }))?;
        let compact: LayoutNode = serde_json::from_value(json!({
            "rect":[0.125,0.25,0.5,0.5],"block_id":"block:id",
        }))?;
        assert_eq!(named, compact);
        Ok(())
    }
}
