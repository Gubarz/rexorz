//! The client.action envelope shared by direct and routed workspace actions.

use super::{SessionView, queries::entries};
use crate::{Result, error::Context};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOrigin {
    Key,
    Palette,
    Api,
    Click,
}

#[derive(Debug, Default, Deserialize)]
pub struct ActionReply {
    #[serde(default)]
    pub result: Value,
    #[serde(default, deserialize_with = "entries")]
    pub client_actions: Vec<ClientInvocation>,
    pub ordered_after: Option<String>,
}

impl ActionReply {
    pub(super) fn decode(payload: Value) -> Result<Self> {
        // Serde also accepts positional arrays for structs. Only objects can queue actions.
        if !payload.is_object() {
            return Ok(Self::default());
        }
        serde_json::from_value(payload).context("invalid Rex client.action reply")
    }
}

#[derive(Debug, Deserialize)]
pub struct ClientInvocation {
    pub action: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Serialize)]
struct ActionRequest<'a> {
    action: &'a str,
    origin: ActionOrigin,
    #[serde(skip_serializing_if = "Value::is_null")]
    args: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    block_id: Option<&'a str>,
}

pub(super) fn request(
    view: Option<&SessionView>,
    action: &str,
    args: &Value,
    origin: ActionOrigin,
    block_id: Option<&str>,
) -> serde_json::Result<Value> {
    let block_id = view.and_then(|view| {
        block_id.or_else(|| {
            view.windows
                .iter()
                .find(|w| Some(&w.window_id) == view.active_window_id.as_ref())
                .and_then(|w| w.focused_block_id.as_deref())
        })
    });
    serde_json::to_value(ActionRequest {
        action,
        origin,
        args,
        session_id: view.map(|view| view.session_id.as_str()),
        block_id,
    })
}

#[cfg(test)]
mod tests {
    use super::{ActionOrigin, ActionReply, request};
    use serde_json::json;

    #[test]
    fn requests_scope_the_explicit_or_focused_block_to_the_session() -> serde_json::Result<()> {
        let view = serde_json::from_value(json!({
            "session_id":"s", "revision":1, "active_window_id":"w",
            "windows":[{"window_id":"w","focused_block_id":"focused","layers":[]}]
        }))?;
        for (origin, wire) in [
            (ActionOrigin::Key, "key"),
            (ActionOrigin::Palette, "palette"),
            (ActionOrigin::Api, "api"),
            (ActionOrigin::Click, "click"),
        ] {
            assert_eq!(
                request(None, "a", &json!(null), origin, Some("other"))?,
                json!({"action":"a","origin":wire})
            );
        }
        assert_eq!(
            request(Some(&view), "a", &json!(null), ActionOrigin::Key, None)?,
            json!({"action":"a","origin":"key","session_id":"s","block_id":"focused"})
        );
        assert_eq!(
            request(
                Some(&view),
                "a",
                &json!({}),
                ActionOrigin::Palette,
                Some("other")
            )?,
            json!({"action":"a","origin":"palette","session_id":"s","block_id":"other","args":{}})
        );
        Ok(())
    }

    #[test]
    fn queued_actions_keep_order_and_skip_malformed_entries() -> crate::Result<()> {
        for payload in [
            json!({}),
            json!({"client_actions":null}),
            json!([null, [{"action":"unexpected"}], null]),
        ] {
            let reply = ActionReply::decode(payload)?;
            assert!(reply.result.is_null() && reply.client_actions.is_empty());
        }
        let reply = ActionReply::decode(json!({
            "result":{"count":2}, "ordered_after":"key-1",
            "client_actions":[{"action":"first"}, null, {}, {"action":42}, ["unexpected",{}],
                              {"action":"last","args":{"index":3}}]
        }))?;
        assert_eq!(reply.result, json!({"count":2}));
        assert_eq!(reply.ordered_after.as_deref(), Some("key-1"));
        assert_eq!(reply.client_actions.len(), 2);
        assert_eq!(reply.client_actions[0].action, "first");
        assert!(reply.client_actions[0].args.is_null());
        assert_eq!(reply.client_actions[1].action, "last");
        assert_eq!(reply.client_actions[1].args, json!({"index":3}));
        Ok(())
    }
}
