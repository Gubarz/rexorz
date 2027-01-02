use super::{
    manifest::{PluginManifest, Slot},
    protocol::{BlockTarget, HostToPlugin, RexApiRequest},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub(crate) socket: PathBuf,
    pub(crate) read_only: bool,
    pub(crate) session_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BlockMount {
    pub(crate) plugin: String,
    pub(crate) surface: String,
    pub(crate) creator: String,
    pub(crate) label: String,
    pub(crate) endpoint: Endpoint,
}

impl BlockMount {
    pub(super) fn belongs_to(&self, manifest: &PluginManifest) -> bool {
        self.plugin == manifest.id
            && manifest.surface(&self.surface).is_some_and(|surface| {
                surface.slot == Slot::BlockRenderer
                    && surface.creator.as_deref() == Some(self.creator.as_str())
            })
    }

    pub(super) fn event(&self, target: &BlockTarget, kind: &str) -> HostToPlugin {
        HostToPlugin::BlockEvent {
            block_id: target.block_id.clone(),
            session_id: target.session_id.clone(),
            kind: kind.to_owned(),
            data: json!({"creator": self.creator, "label": self.label, "surface_id": self.surface}),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Routes {
    pub(crate) window_revisions: HashMap<(String, String), u64>,
    pub(crate) active: Option<Endpoint>,
    pub(crate) blocks: HashMap<BlockTarget, BlockMount>,
}

#[derive(Default, PartialEq, Eq)]
pub(crate) struct WindowRoutes {
    pub(crate) endpoint: Option<Endpoint>,
    pub(crate) blocks: HashMap<BlockTarget, BlockMount>,
}

/// Workspace windows compete for the active endpoint, but all visible block
/// mounts remain eligible, including those in other windows.
#[derive(Default)]
pub(super) struct RouteTable {
    owner: Option<u64>,
    windows: BTreeMap<u64, WindowRoutes>,
}

impl RouteTable {
    pub(super) fn owner(&self) -> Option<u64> {
        self.owner
    }

    pub(super) fn update(&mut self, id: u64, active: bool, routes: WindowRoutes) -> bool {
        let claim = self.owner.is_none() || (active && self.owner != Some(id));
        if claim {
            self.owner = Some(id);
        }
        if self.windows.get(&id) == Some(&routes) {
            return claim;
        }
        self.windows.insert(id, routes);
        true
    }

    pub(super) fn retain_open(&mut self, open: &[u64]) {
        self.windows.retain(|id, _| open.contains(id));
        if self.owner.is_some_and(|id| !self.windows.contains_key(&id)) {
            self.owner = self
                .windows
                .iter()
                .min_by_key(|(_, routes)| {
                    routes
                        .endpoint
                        .as_ref()
                        .map_or(2, |e| u8::from(e.read_only))
                })
                .map(|(&id, _)| id);
        }
    }

    pub(super) fn resolve(&self) -> WindowRoutes {
        let owner = self.owner.and_then(|id| self.windows.get(&id));
        let mut resolved = WindowRoutes {
            endpoint: owner.and_then(|routes| routes.endpoint.clone()),
            blocks: HashMap::new(),
        };
        // Prefer a writable mount, then the owner, then the lowest window ID.
        let others = self
            .windows
            .iter()
            .filter_map(|(&id, routes)| (Some(id) != self.owner).then_some(routes));
        for routes in owner.into_iter().chain(others) {
            for (target, mount) in &routes.blocks {
                let existing = resolved
                    .blocks
                    .entry(target.clone())
                    .or_insert_with(|| mount.clone());
                if existing.endpoint.read_only && !mount.endpoint.read_only {
                    existing.clone_from(mount);
                }
            }
        }
        resolved
    }
}

struct Call {
    socket: PathBuf,
    method: String,
    session_id: Option<String>,
    payload: Value,
}

impl Call {
    fn resolve(
        request: &RexApiRequest,
        manifest: &PluginManifest,
        routes: &Routes,
    ) -> Result<Self> {
        let args = request.args.as_object().cloned().unwrap_or_default();
        let permissions = &manifest.permissions;
        let (method, endpoint, payload) = if let Some(block_id) = &request.block_id {
            let session_id = request
                .session_id
                .clone()
                .filter(|session| !session.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("Block calls require a session ID"))?;
            ensure!(
                !block_id.trim().is_empty(),
                "Block calls require a block ID"
            );
            let target = BlockTarget {
                session_id,
                block_id: block_id.clone(),
            };
            let mount = routes
                .blocks
                .get(&target)
                .filter(|mount| mount.belongs_to(manifest))
                .ok_or_else(|| anyhow::anyhow!("Rex block is not mounted by this plugin"))?;
            let prefix = format!("{}.", mount.creator);
            let method = if request.method.starts_with(&prefix) {
                request.method.clone()
            } else {
                ensure!(
                    !request.method.contains('.'),
                    "Rex method must belong to {}",
                    mount.creator
                );
                format!("{prefix}{}", request.method)
            };
            ensure!(
                permissions.allows_api(&method),
                "Rex API permission denied for {method}"
            );
            let payload = json!({"block_id": target.block_id, "args": args});
            (method, &mount.endpoint, payload)
        } else {
            let method = &request.method;
            ensure!(
                !args.contains_key("block_id") && !args.contains_key("session_id"),
                "Rex API targets belong in the request envelope"
            );
            ensure!(
                method
                    .split_once('.')
                    .is_some_and(|(scope, name)| !name.contains('.') && scope != "block")
                    && !routes.blocks.values().any(|mount| method
                        .strip_prefix(&mount.creator)
                        .is_some_and(|suffix| suffix.starts_with('.'))),
                "Block methods require a mounted block target"
            );
            ensure!(
                !matches!(
                    method.as_str(),
                    "server.stop" | "server.shutdown" | "server.restart"
                ),
                "Server shutdown and restart are unavailable to plugins"
            );
            ensure!(
                permissions.rex_api.iter().any(|entry| entry == method),
                "Rex API permission denied for {method}"
            );
            let endpoint = routes
                .active
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("No active Rex workspace"))?;
            if let Some(session_id) = &request.session_id {
                ensure!(
                    endpoint.session_id.as_ref() == Some(session_id),
                    "Session is not active in the Rex workspace"
                );
            }
            (method.clone(), endpoint, Value::Object(args))
        };
        ensure!(
            !endpoint.read_only,
            "Rex API calls require a writable workspace"
        );
        Ok(Self {
            socket: endpoint.socket.clone(),
            method,
            session_id: request.session_id.clone(),
            payload,
        })
    }

    async fn run(self) -> Result<Value> {
        Ok(rex_api::raw::call_api(
            &self.socket,
            "rexorz-plugin",
            &self.method,
            self.session_id.as_deref(),
            self.payload,
        )
        .await?)
    }
}

pub(super) fn call(
    request: RexApiRequest,
    manifest: &PluginManifest,
    routes: &Routes,
) -> impl Future<Output = HostToPlugin> + use<> {
    let call = Call::resolve(&request, manifest, routes);
    async move {
        let result = match call {
            Ok(call) => call.run().await,
            Err(error) => Err(error),
        };
        reply(request, result)
    }
}

pub(super) fn reply(request: RexApiRequest, result: Result<Value>) -> HostToPlugin {
    let data = match result {
        Ok(result) => {
            let data = json!({"request_id": request.request_id, "ok": true, "result": result});
            if serde_json::to_vec(&data)
                .is_ok_and(|bytes| bytes.len() <= super::protocol::MAX_MESSAGE_BYTES - 1024)
            {
                data
            } else {
                json!({"request_id": request.request_id, "ok": false, "error": "Rex API response exceeds plugin message limit"})
            }
        }
        Err(error) => {
            let message = format!("{error:#}");
            let message: String = message.chars().take(4096).collect();
            json!({"request_id": request.request_id, "ok": false, "error": message})
        }
    };
    HostToPlugin::BlockEvent {
        block_id: request.block_id.unwrap_or_default(),
        session_id: request.session_id.unwrap_or_default(),
        kind: "method_reply".into(),
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BlockMount, BlockTarget, Call, Endpoint, PluginManifest, RexApiRequest, RouteTable, Routes,
        WindowRoutes,
    };
    use serde_json::json;

    fn window(socket: &str, read_only: bool) -> WindowRoutes {
        WindowRoutes {
            endpoint: Some(Endpoint {
                socket: socket.into(),
                read_only,
                session_id: Some("session".into()),
            }),
            ..WindowRoutes::default()
        }
    }

    #[test]
    fn focus_changes_ownership_even_when_the_endpoint_is_unchanged() {
        let mut table = RouteTable::default();
        assert!(table.update(4, false, window("first", false)));
        table.update(2, false, window("second", false));
        table.update(1, false, window("reader", true));
        table.update(0, false, WindowRoutes::default());
        assert_eq!(table.owner(), Some(4));
        assert!(table.update(1, true, window("reader", true)));
        assert!(!table.update(1, true, window("reader", true)));
        assert_eq!(table.resolve().endpoint, window("reader", true).endpoint);

        table.retain_open(&[0, 1, 2]);
        assert_eq!(table.owner(), Some(1));
        table.retain_open(&[0, 2]);
        assert_eq!(table.resolve().endpoint, window("second", false).endpoint);
        table.retain_open(&[]);
        assert_eq!(table.owner(), None);
        assert!(table.resolve().endpoint.is_none());
    }

    #[test]
    fn duplicate_mounts_prefer_writable_then_focused_then_lowest_id() {
        let target = BlockTarget {
            session_id: "session".into(),
            block_id: "block".into(),
        };
        let mounted = |socket, read_only| {
            let mut routes = window(socket, read_only);
            routes.blocks.insert(
                target.clone(),
                BlockMount {
                    plugin: "counter".into(),
                    surface: "view".into(),
                    creator: "org.example.counter".into(),
                    label: "Count".into(),
                    endpoint: routes.endpoint.clone().unwrap(),
                },
            );
            routes
        };
        let mut table = RouteTable::default();
        table.update(5, true, mounted("first", false));
        table.update(2, false, mounted("second", false));
        assert_eq!(
            table.resolve().blocks[&target].endpoint,
            window("first", false).endpoint.unwrap()
        );
        table.update(1, true, mounted("reader", true));
        let routes = table.resolve();
        assert_eq!(routes.endpoint, window("reader", true).endpoint);
        assert_eq!(
            routes.blocks[&target].endpoint,
            window("second", false).endpoint.unwrap()
        );
        table.retain_open(&[1]);
        assert!(table.resolve().blocks[&target].endpoint.read_only);
        table.retain_open(&[]);
        assert!(table.resolve().blocks.is_empty());
    }

    #[test]
    fn scopes_creator_permissions_to_the_plugins_writable_mount() {
        let target = BlockTarget {
            session_id: "session".into(),
            block_id: "block".into(),
        };
        let endpoint = Endpoint {
            socket: "/private/rex.sock".into(),
            read_only: false,
            session_id: Some("session".into()),
        };
        let mut routes = Routes {
            active: Some(endpoint.clone()),
            ..Default::default()
        };
        routes.blocks.insert(
            target.clone(),
            BlockMount {
                plugin: "counter".into(),
                surface: "view".into(),
                creator: "org.example.counter".into(),
                label: "Count".into(),
                endpoint,
            },
        );
        let mut manifest: PluginManifest = serde_json::from_value(json!({
            "id": "counter", "name": "Counter", "command": ["/bin/true"],
            "surfaces": [{"id": "view", "slot": "block_renderer", "creator": "org.example.counter"}],
            "permissions": {"rex_api": ["org.example.counter.*", "org.example.counter.add", "session.list"]}
        }))
        .unwrap();
        let mut request = RexApiRequest {
            request_id: "1".into(),
            method: "add".into(),
            session_id: Some(target.session_id),
            block_id: Some(target.block_id),
            args: json!({"amount": 1}),
        };
        let call = Call::resolve(&request, &manifest, &routes).unwrap();
        assert_eq!(call.method, "org.example.counter.add");
        assert_eq!(call.payload["block_id"], "block");
        manifest.id = "other".into();
        assert!(Call::resolve(&request, &manifest, &routes).is_err());
        manifest.id = "counter".into();
        request.method = "org.example.counterfeit.add".into();
        assert!(Call::resolve(&request, &manifest, &routes).is_err());
        request.method = "org.example.counter.add".into();
        let surface = manifest.surfaces.pop().unwrap();
        assert!(Call::resolve(&request, &manifest, &routes).is_err());
        manifest.surfaces.push(surface);
        request.block_id = None;
        assert!(Call::resolve(&request, &manifest, &routes).is_err());
        request.args = json!({"session_id":"other","block_id":"other","args":{"amount":1}});
        assert!(Call::resolve(&request, &manifest, &routes).is_err());
        request.method = "session.list".into();
        for args in [
            json!({"block_id":"elsewhere"}),
            json!({"session_id":"elsewhere"}),
        ] {
            request.args = args;
            assert!(Call::resolve(&request, &manifest, &routes).is_err());
        }
        request.args = json!({});
        request.session_id = Some("elsewhere".into());
        assert!(Call::resolve(&request, &manifest, &routes).is_err());
        request.session_id = None;
        assert!(Call::resolve(&request, &manifest, &routes).is_ok());
        routes.active.as_mut().unwrap().read_only = true;
        assert!(Call::resolve(&request, &manifest, &routes).is_err());
    }
}
