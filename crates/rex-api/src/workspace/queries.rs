//! Read-only queries on the workspace's attached control connection.

use super::{LayoutAction, Workspace};
use crate::Result;
use crate::connection::revision;
use crate::error::{Context, ensure};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Value, json};

/// The request is already queued. Waiting for the reply does not borrow the workspace.
pub type QueryReceipt<T> = BoxFuture<'static, Result<T>>;

#[derive(Debug, Deserialize)]
pub struct BlockShortcuts {
    #[serde(deserialize_with = "entries")]
    pub actions: Vec<BlockAction>,
}

#[derive(Debug, Deserialize)]
pub struct BlockAction {
    pub action: Option<String>,
    pub method: Option<String>,
    #[serde(default)]
    pub args: Value,
    #[serde(default)]
    pub checked: bool,
    #[serde(default, deserialize_with = "disabled_reason")]
    pub disabled_reason: Option<String>,
}

fn disabled_reason<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.filter(|reason| !reason.is_empty()))
}

fn local_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('.')
}

impl BlockAction {
    pub fn name(&self) -> Option<&str> {
        self.action
            .as_deref()
            .or(self.method.as_deref())
            .filter(|name| local_name(name))
    }
}

#[derive(Debug, Deserialize)]
pub struct BlockMenu {
    #[serde(default, deserialize_with = "entries")]
    pub items: Vec<MenuItem>,
}

#[derive(Debug, Deserialize)]
pub struct MenuItem {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub separator: bool,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default, deserialize_with = "optional_entries")]
    pub items: Option<Vec<MenuItem>>,
    #[serde(flatten)]
    pub state: BlockAction,
}

impl MenuItem {
    /// Menus can invoke only an explicit action, not a raw block method.
    pub fn name(&self) -> Option<&str> {
        self.state.action.as_deref().filter(|name| local_name(name))
    }
}

// A malformed entry from a block must not discard its valid siblings.
fn optional_entries<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> std::result::Result<Option<Vec<T>>, D::Error> {
    Ok(
        Option::<Vec<Value>>::deserialize(deserializer)?.map(|rows| {
            rows.into_iter()
                .filter(Value::is_object)
                .filter_map(|row| serde_json::from_value(row).ok())
                .collect()
        }),
    )
}

// A null list is an empty snapshot. A missing list is an invalid response.
pub(super) fn entries<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> std::result::Result<Vec<T>, D::Error> {
    Ok(optional_entries(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ServerDiagnostics {
    pub instance_id: Option<String>,
    pub process: ProcessMetrics,
    pub counts: ServerCounts,
    pub queues: ServerQueues,
}

#[derive(Debug, Default, Deserialize)]
pub struct ProcessMetrics {
    pub memory_bytes: Option<u64>,
    pub memory_kind: Option<String>,
    pub rss_bytes: Option<u64>,
    pub threads: Option<u64>,
    pub open_files: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ServerCounts {
    pub sessions: Option<u64>,
    pub windows: Option<u64>,
    pub blocks: Option<u64>,
    pub clients: Option<u64>,
    pub data_streams: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ServerQueues {
    pub client_events: Option<u64>,
    pub data_backlog_bytes: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct TargetCompletions {
    #[serde(default, deserialize_with = "entries")]
    pub completions: Vec<TargetCompletion>,
}

#[derive(Debug, Deserialize)]
pub struct TargetCompletion {
    pub value: Option<String>,
    pub target: TargetCandidate,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(try_from = "WireTarget")]
pub struct TargetCandidate {
    pub id: String,
    pub label: String,
    pub location: String,
    pub kind: TargetKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
    Session,
    Window(u64),
    Block,
}

#[derive(Debug, PartialEq)]
pub enum TargetResolution {
    Resolved(LayoutAction),
    Ambiguous(Vec<TargetCandidate>),
    Unavailable,
    NotFound(Option<String>),
}

// Suggestions need display metadata. Navigation needs the entire chain of IDs.
#[derive(Deserialize)]
struct WireTarget {
    kind: String,
    session_id: Option<String>,
    window_id: Option<String>,
    block_id: Option<String>,
    ordinal: Option<u64>,
    label: Option<String>,
    #[serde(rename = "where")]
    location: Option<String>,
}

impl TryFrom<WireTarget> for TargetCandidate {
    type Error = &'static str;

    fn try_from(target: WireTarget) -> std::result::Result<Self, Self::Error> {
        let (kind, id) = match target.kind.as_str() {
            "session" => (TargetKind::Session, target.session_id),
            "window" => (
                TargetKind::Window(target.ordinal.ok_or("missing ordinal")?),
                target.window_id,
            ),
            "block" if target.window_id.is_some() => (TargetKind::Block, target.block_id),
            _ => return Err("unsupported or detached target"),
        };
        Ok(Self {
            id: id.ok_or("missing target ID")?,
            label: target.label.unwrap_or_default(),
            location: target.location.unwrap_or_default(),
            kind,
        })
    }
}

impl WireTarget {
    fn navigation(self) -> Option<LayoutAction> {
        let (window, block) = match self.kind.as_str() {
            "session" => (None, None),
            "window" => (Some(self.window_id?), None),
            "block" => (Some(self.window_id?), Some(self.block_id?)),
            _ => return None,
        };
        Some(LayoutAction::Navigate {
            session: self.session_id?,
            window,
            block,
        })
    }
}

impl<'de> Deserialize<'de> for TargetResolution {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Batch {
            results: Option<Vec<Option<Match>>>,
        }

        #[derive(Deserialize)]
        struct Match {
            status: String,
            target: Option<WireTarget>,
            #[serde(default, deserialize_with = "entries")]
            candidates: Vec<TargetCandidate>,
            reason: Option<String>,
        }

        // We sent one query. Never substitute a later result if its reply is malformed.
        let Some(first) = Batch::deserialize(deserializer)?
            .results
            .and_then(|results| results.into_iter().next().flatten())
        else {
            return Ok(Self::NotFound(None));
        };
        Ok(match first.status.as_str() {
            "resolved" => first
                .target
                .and_then(WireTarget::navigation)
                .map_or(Self::Unavailable, Self::Resolved),
            "ambiguous" => Self::Ambiguous(first.candidates),
            _ => Self::NotFound(first.reason.filter(|reason| !reason.is_empty())),
        })
    }
}

impl Workspace {
    fn target_args(&self) -> Value {
        let mut args = json!({"kinds":["session","window","block"]});
        if let Some(view) = &self.state.view {
            args["context"] = json!({"session_id":view.session_id});
        }
        args
    }

    pub fn begin_target_completion(
        &mut self,
        prefix: &str,
    ) -> Result<QueryReceipt<TargetCompletions>> {
        let mut args = self.target_args();
        args["prefix"] = prefix.into();
        self.start_query("target.complete", args)
    }

    pub fn begin_target_resolution(
        &mut self,
        query: &str,
    ) -> Result<QueryReceipt<TargetResolution>> {
        let mut args = self.target_args();
        args["queries"] = json!([query]);
        self.start_query("target.resolve", args)
    }

    pub fn begin_block_shortcuts(
        &mut self,
        session: &str,
        block: &str,
    ) -> Result<QueryReceipt<BlockShortcuts>> {
        revision::require(
            self.state.server.api_revision,
            revision::BLOCK_ACTIONS,
            "Live block actions",
        )?;
        self.start_query(
            "block.method",
            json!({"session_id": session, "block_id": block, "method": "shortcuts"}),
        )
    }

    pub fn begin_block_menu(
        &mut self,
        session: &str,
        block: &str,
        col: u16,
        row: u16,
    ) -> Result<QueryReceipt<BlockMenu>> {
        revision::require(
            self.state.server.api_revision,
            revision::BLOCK_ACTIONS,
            "Block menus",
        )?;
        self.start_query(
            "block.method",
            json!({"session_id": session, "block_id": block, "method": "menu",
                "args": {"at": {"x": col, "y": row}}}),
        )
    }

    pub fn begin_server_diagnostics(&mut self) -> Result<QueryReceipt<ServerDiagnostics>> {
        ensure!(
            self.state.server.supports_server_diagnostics(),
            "Server diagnostics require a supported local connection"
        );
        self.start_query("server.diagnostics", json!({}))
    }

    fn start_query<T: DeserializeOwned>(
        &mut self,
        method: &'static str,
        payload: Value,
    ) -> Result<QueryReceipt<T>> {
        let id = self.request_id()?.to_string();
        let receipt = self.socket.start_request(id, method, payload)?;
        Ok(Box::pin(async move {
            serde_json::from_value(receipt.await??)
                .with_context(|| format!("Invalid Rex response for {method}"))
        }))
    }
}
