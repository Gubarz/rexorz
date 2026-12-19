use super::{
    LayoutNodeTemplate, SHELL_FLAVOR, SessionLayoutSpec, SplitDirection, flavor_names,
    supports_terminal_env,
};
use crate::Result;
use crate::error::{Context, ensure};
use crate::{
    connection::{RequestRejected, Socket, WorkspaceControl},
    workspace::{FocusTarget, Workspace, sessions::terminal_command},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{collections::HashSet, future::Future, time::Duration};
use tokio::time::timeout;

const DEADLINES: Deadlines = Deadlines {
    operation: Duration::from_secs(10),
    cleanup: Duration::from_secs(5),
};
const UNKNOWN_OUTCOME: &str =
    "Rex session creation outcome is unknown. Check the server's sessions before retrying";

#[derive(Clone, Copy)]
struct Deadlines {
    operation: Duration,
    cleanup: Duration,
}

#[derive(Serialize)]
struct CreateRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'a str>,
    initial_windows: Vec<PlannedWindow<'a>>,
}

#[derive(Serialize)]
struct PlannedWindow<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    window_label: Option<&'a str>,
    layout: PlannedNode<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum PlannedNode<'a> {
    Split {
        direction: SplitDirection,
        ratio: f32,
        before: Box<Self>,
        after: Box<Self>,
    },
    Block {
        #[serde(skip_serializing_if = "Option::is_none")]
        host: Option<&'a str>,
        flavor: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        options: Option<ShellOptions<'a>>,
    },
}

#[derive(Serialize)]
struct ShellOptions<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    shell: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    initial_input: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    env: Option<&'a Map<String, Value>>,
}

struct PlannedFloat<'a> {
    window: usize,
    bounds: [f32; 4],
    minimized: bool,
    layout: PlannedNode<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlannedFocus {
    Window(usize),
    Tiled { window: usize, pane: usize },
    Floating { layer: usize, pane: usize },
}

struct SessionPlan<'a> {
    request: CreateRequest<'a>,
    floats: Vec<PlannedFloat<'a>>,
    focus: Option<PlannedFocus>,
}

impl<'a> PlannedNode<'a> {
    fn prepare(
        node: &'a LayoutNodeTemplate,
        startup: Option<&'a [String]>,
        inherited_cwd: Option<&'a str>,
        flavors: &HashSet<String>,
        terminal_env: bool,
    ) -> Result<Self> {
        Ok(match node {
            LayoutNodeTemplate::Split {
                direction,
                ratio,
                before,
                after,
            } => Self::Split {
                direction: *direction,
                ratio: *ratio,
                before: Box::new(Self::prepare(
                    before,
                    startup,
                    inherited_cwd,
                    flavors,
                    terminal_env,
                )?),
                after: Box::new(Self::prepare(
                    after,
                    startup,
                    inherited_cwd,
                    flavors,
                    terminal_env,
                )?),
            },
            LayoutNodeTemplate::Pane(pane) => {
                let flavor = if pane.host.is_some() || flavors.contains(&pane.flavor) {
                    &pane.flavor
                } else {
                    SHELL_FLAVOR
                };
                let env = pane.env.as_deref().filter(|env| !env.is_empty());
                if env.is_some() {
                    ensure!(
                        flavor == SHELL_FLAVOR,
                        "Environment overrides require a shell pane"
                    );
                    ensure!(
                        terminal_env,
                        "This Rex server does not support terminal environment overrides"
                    );
                }
                let options = if flavor == SHELL_FLAVOR {
                    let command = terminal_command(
                        pane.command
                            .as_deref()
                            .or(startup.filter(|_| pane.shell.is_none() && pane.host.is_none())),
                    )?;
                    let shell = pane.shell.as_deref().or(command.map(|_| "none"));
                    let cwd = match pane.cwd.as_deref() {
                        Some("$CWD") => inherited_cwd.filter(|_| pane.host.is_none()),
                        path => path,
                    };
                    ensure!(
                        cwd.is_none_or(|path| !path.contains('\0')),
                        "Invalid working directory"
                    );
                    let initial_input = pane.initial_input.as_deref();
                    (shell.is_some()
                        || command.is_some()
                        || cwd.is_some()
                        || initial_input.is_some()
                        || env.is_some())
                    .then_some(ShellOptions {
                        shell,
                        command,
                        cwd,
                        initial_input,
                        env,
                    })
                } else {
                    None
                };
                Self::Block {
                    host: pane.host.as_deref(),
                    flavor,
                    label: pane.label.as_deref(),
                    options,
                }
            }
        })
    }
}

impl<'a> SessionPlan<'a> {
    fn prepare(
        spec: &'a SessionLayoutSpec,
        startup: Option<&'a [String]>,
        flavors: &HashSet<String>,
        terminal_env: bool,
        attached: bool,
    ) -> Result<Self> {
        let template = &spec.template;
        template.validate()?;
        let mut initial_windows = Vec::with_capacity(template.tabs.len());
        let mut floats = Vec::new();
        let mut focus = (attached || template.tabs.len() > 1)
            .then(|| PlannedFocus::Window(template.active_tab.unwrap_or_default()));
        let prepare = |root| {
            PlannedNode::prepare(
                root,
                startup,
                spec.inherited_cwd.as_deref(),
                flavors,
                terminal_env,
            )
        };
        for (window, tab) in template.tabs.iter().enumerate() {
            initial_windows.push(PlannedWindow {
                window_label: tab.label.as_deref(),
                layout: prepare(&tab.root)?,
            });
            if let Some(pane) = tab.root.focus_index() {
                focus = Some(PlannedFocus::Tiled { window, pane });
            }
            for layer in &tab.floats {
                if let Some(pane) = layer.root.focus_index() {
                    focus = Some(PlannedFocus::Floating {
                        layer: floats.len(),
                        pane,
                    });
                }
                floats.push(PlannedFloat {
                    window,
                    bounds: layer.bounds,
                    minimized: layer.minimized,
                    layout: prepare(&layer.root)?,
                });
            }
        }
        Ok(Self {
            request: CreateRequest {
                label: template.session_label.as_deref(),
                initial_windows,
            },
            floats,
            focus,
        })
    }

    async fn execute(
        &self,
        session: &mut impl LayoutSession,
        previous: Option<&str>,
        deadlines: Deadlines,
    ) -> Result<String> {
        let created = match within(
            deadlines.operation,
            "creating the Rex session",
            session.create(&self.request),
        )
        .await
        {
            Err(error) if !error.rejection().is_some() => {
                return Err(error.with_context(UNKNOWN_OUTCOME));
            }
            result => result?,
        };
        let id = created.id;
        ensure!(
            Some(id.as_str()) != previous,
            "{UNKNOWN_OUTCOME}. Rex returned the previous session ID"
        );
        let result = self
            .finish(session, &id, created.windows, deadlines.operation)
            .await;
        if let Err(error) = result {
            return Err(rollback(session, &id, previous, error, deadlines.cleanup).await);
        }
        within(
            deadlines.operation,
            "refreshing the new session",
            session.refresh(),
        )
        .await
        .with_context(|| {
            format!("Rex session {id} was created. Refreshing the workspace failed")
        })?;
        Ok(id)
    }

    async fn finish(
        &self,
        session: &mut impl LayoutSession,
        id: &str,
        windows: Result<Vec<CreatedWindow>>,
        deadline: Duration,
    ) -> Result<()> {
        let windows = windows?;
        ensure!(
            windows.len() == self.request.initial_windows.len(),
            "Rex returned the wrong number of initial windows"
        );
        let window_ids = windows
            .iter()
            .map(|window| reply_id(Some(&window.window_id), "an initial window ID"))
            .collect::<Result<Vec<_>>>()?;
        let mut focus = match self.focus {
            Some(PlannedFocus::Window(window)) => {
                Some(FocusTarget::Tab(window_ids[window].to_owned()))
            }
            Some(PlannedFocus::Tiled { window, pane }) => {
                Some(pane_focus(&windows[window].block_ids, pane)?)
            }
            Some(PlannedFocus::Floating { .. }) | None => None,
        };
        within(deadline, "selecting the new session", session.select(id)).await?;
        for (index, layer) in self.floats.iter().enumerate() {
            let created = within(
                deadline,
                "adding a floating layer",
                session.add_layer(id, window_ids[layer.window], layer),
            )
            .await?;
            if layer.minimized {
                let layer_id = reply_id(created.layer_id.as_deref(), "a floating layer ID")?;
                within(
                    deadline,
                    "minimizing a floating layer",
                    session.minimize(id, layer_id),
                )
                .await?;
            }
            if let Some(PlannedFocus::Floating { layer, pane }) = self.focus
                && layer == index
            {
                focus = Some(pane_focus(&created.block_ids, pane)?);
            }
        }
        if let Some(target) = focus {
            within(deadline, "setting layout focus", session.focus(id, target)).await?;
        }
        Ok(())
    }
}

async fn within<T>(
    duration: Duration,
    operation: &str,
    future: impl Future<Output = Result<T>>,
) -> Result<T> {
    timeout(duration, future)
        .await
        .with_context(|| format!("Timed out while {operation}"))?
}

async fn rollback(
    session: &mut impl LayoutSession,
    id: &str,
    previous: Option<&str>,
    failure: crate::ApiError,
    deadline: Duration,
) -> crate::ApiError {
    let destroyed = within(deadline, "destroying the new session", session.destroy(id)).await;
    let restored = within(deadline, "restoring the workspace selection", async {
        if let Some(previous) = previous {
            session.select(previous).await?;
        }
        session.refresh().await
    })
    .await;
    match (destroyed, restored) {
        (Ok(()), Ok(())) => failure,
        (Err(destroy), Ok(())) => {
            crate::error::protocol_error!(
                "Could not roll back Rex session {id}: {destroy:#}. Creation failed: {failure:#}"
            )
        }
        (Ok(()), Err(restore)) => crate::error::protocol_error!(
            "Rolled back Rex session {id}, but could not restore the workspace selection: {restore:#}. Creation failed: {failure:#}"
        ),
        (Err(destroy), Err(restore)) => crate::error::protocol_error!(
            "Could not roll back Rex session {id}: {destroy:#}. Could not restore the workspace selection: {restore:#}. Creation failed: {failure:#}"
        ),
    }
}

struct CreatedSession {
    id: String,
    windows: Result<Vec<CreatedWindow>>,
}

impl CreatedSession {
    fn from_reply(mut reply: Value) -> Result<Self> {
        Ok(Self {
            id: reply_id(reply["session_id"].as_str(), "the new session ID")?.to_owned(),
            windows: serde_json::from_value(reply["initial_windows"].take())
                .context("Invalid initial windows in Rex session creation reply"),
        })
    }
}

#[derive(Deserialize)]
struct CreatedWindow {
    window_id: String,
    #[serde(default)]
    block_ids: Vec<String>,
}

#[derive(Deserialize)]
struct CreatedLayer {
    layer_id: Option<String>,
    #[serde(default)]
    block_ids: Vec<String>,
}

fn reply_id<'a>(id: Option<&'a str>, name: &str) -> Result<&'a str> {
    id.filter(|id| !id.is_empty())
        .with_context(|| format!("Rex omitted {name}"))
}

fn pane_focus(blocks: &[String], pane: usize) -> Result<FocusTarget> {
    let id = reply_id(blocks.get(pane).map(String::as_str), "the focused pane ID")?;
    Ok(FocusTarget::Pane(id.to_owned()))
}

trait LayoutSession {
    async fn create(&mut self, request: &CreateRequest<'_>) -> Result<CreatedSession>;
    async fn select(&mut self, id: &str) -> Result<()>;
    async fn add_layer(
        &mut self,
        id: &str,
        window: &str,
        layer: &PlannedFloat<'_>,
    ) -> Result<CreatedLayer>;
    async fn minimize(&mut self, id: &str, layer: &str) -> Result<()>;
    async fn focus(&mut self, id: &str, target: FocusTarget) -> Result<()>;
    async fn destroy(&mut self, id: &str) -> Result<()>;
    async fn refresh(&mut self) -> Result<()>;
}

pub(in crate::workspace) enum RexLayoutSession<'a> {
    Attached(&'a mut Workspace),
    Setup {
        control: WorkspaceControl,
        next: u64,
    },
}

pub(in crate::workspace) async fn create_session(
    session: &mut RexLayoutSession<'_>,
    spec: &SessionLayoutSpec,
    startup: Option<&[String]>,
) -> Result<String> {
    let (flavors, terminal_env, previous, attached) = match session {
        RexLayoutSession::Attached(workspace) => (
            workspace.state.block_flavors.clone(),
            workspace.state.supports_terminal_env,
            workspace
                .state
                .view
                .as_ref()
                .map(|view| view.session_id.clone()),
            true,
        ),
        RexLayoutSession::Setup { .. } => {
            let creators = session.request("block_creator.list", json!({})).await?;
            (
                flavor_names(&creators),
                supports_terminal_env(&creators),
                None,
                false,
            )
        }
    };
    let plan = SessionPlan::prepare(spec, startup, &flavors, terminal_env, attached)
        .map_err(|error| RequestRejected::local("invalid_layout", &format!("{error:#}")))?;
    plan.execute(session, previous.as_deref(), DEADLINES).await
}

impl RexLayoutSession<'_> {
    pub(in crate::workspace) fn setup(socket: Socket, revision: u64) -> Self {
        Self::Setup {
            control: WorkspaceControl::new(socket, revision),
            next: 0,
        }
    }

    pub(in crate::workspace) async fn request(
        &mut self,
        method: &'static str,
        args: Value,
    ) -> Result<Value> {
        let reply = match self {
            Self::Attached(workspace) => workspace.rpc(method, args).await,
            Self::Setup { control, next } => {
                *next += 1;
                control
                    .request(next.to_string(), method, args, |_| {})
                    .await
            }
        };
        Ok(reply?.1)
    }
}

impl LayoutSession for RexLayoutSession<'_> {
    async fn create(&mut self, request: &CreateRequest<'_>) -> Result<CreatedSession> {
        CreatedSession::from_reply(self.request("session.create", json!(request)).await?)
    }

    async fn select(&mut self, id: &str) -> Result<()> {
        match self {
            Self::Attached(workspace) => workspace.select_session(id).await,
            Self::Setup { .. } => self
                .request("session.attach", json!({"session_id":id}))
                .await
                .map(|_| ()),
        }
    }

    async fn add_layer(
        &mut self,
        id: &str,
        window: &str,
        layer: &PlannedFloat<'_>,
    ) -> Result<CreatedLayer> {
        let reply = self.request("session.new_layer", json!({
            "session_id":id, "window_id":window, "bounds":layer.bounds, "layout":layer.layout,
        })).await?;
        serde_json::from_value(reply).context("Invalid floating layer in Rex reply")
    }

    async fn minimize(&mut self, id: &str, layer: &str) -> Result<()> {
        self.request(
            "session.set_layer_state",
            json!({"session_id":id, "layer_id":layer, "state":"minimized"}),
        )
        .await?;
        Ok(())
    }

    async fn focus(&mut self, id: &str, target: FocusTarget) -> Result<()> {
        let (method, payload) = match target {
            FocusTarget::Tab(window) => (
                "session.focus_window",
                json!({"session_id":id, "window_id":window}),
            ),
            FocusTarget::Pane(block) => (
                "session.focus_block",
                json!({"session_id":id, "block_id":block}),
            ),
        };
        self.request(method, payload).await?;
        Ok(())
    }

    async fn destroy(&mut self, id: &str) -> Result<()> {
        self.request("session.destroy", json!({"session_id":id}))
            .await?;
        Ok(())
    }

    async fn refresh(&mut self) -> Result<()> {
        match self {
            Self::Attached(workspace) => workspace.reconcile(true, true).await,
            Self::Setup { .. } => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
