use super::images::{MAX_IMAGES_PER_TREE, PngImage, deserialize_with_image_limit};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const API_VERSION: u32 = 1;
pub(crate) const MAX_MESSAGE_BYTES: usize = 512 * 1024;
pub(crate) const MAX_NODES: usize = 2_000;
pub(crate) const MAX_DEPTH: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Tone {
    #[default]
    Neutral,
    Muted,
    Accent,
    Ok,
    Warn,
    Danger,
    Info,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TextWeight {
    #[default]
    Normal,
    Medium,
    Semibold,
    Bold,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Align {
    Start,
    #[default]
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Justify {
    #[default]
    Start,
    Center,
    End,
    Between,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum UiAction {
    RexAction {
        action: String,
        #[serde(default)]
        args: Value,
    },
    OpenPopover {
        surface: String,
    },
    OpenWindow {
        surface: String,
    },
    OpenHud {
        surface: String,
    },
    CloseSurface {
        surface: String,
    },
    PluginEvent {
        event: String,
        #[serde(default)]
        payload: Value,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ListItem {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    #[serde(default)]
    pub(crate) badge: Option<String>,
    #[serde(default)]
    pub(crate) tone: Tone,
    #[serde(default)]
    pub(crate) active: bool,
    #[serde(default)]
    pub(crate) on_click: Option<UiAction>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TabItem {
    pub(crate) id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) active: bool,
    #[serde(default)]
    pub(crate) badge: Option<String>,
    #[serde(default)]
    pub(crate) tone: Tone,
    #[serde(default)]
    pub(crate) on_click: Option<UiAction>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum DrawOp {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        radius: f32,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        #[serde(default = "default_stroke")]
        width: f32,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        color: Option<String>,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        color: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SelectOption {
    pub(crate) value: String,
    pub(crate) label: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BlockTarget {
    pub(crate) session_id: String,
    pub(crate) block_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RenderTarget(pub(crate) Option<BlockTarget>);

fn supplied_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let id = String::deserialize(d)?;
    if id.trim().is_empty() {
        return Err(serde::de::Error::custom("target IDs cannot be blank"));
    }
    Ok(Some(id))
}

impl<'de> Deserialize<'de> for RenderTarget {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            #[serde(default, deserialize_with = "supplied_id")]
            session_id: Option<String>,
            #[serde(default, deserialize_with = "supplied_id")]
            block_id: Option<String>,
        }
        let fields = Fields::deserialize(d)?;
        match (fields.session_id, fields.block_id) {
            (None, None) => Ok(Self(None)),
            (Some(session_id), Some(block_id)) => Ok(Self(Some(BlockTarget {
                session_id,
                block_id,
            }))),
            _ => Err(serde::de::Error::custom(
                "render and clear require both session_id and block_id",
            )),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct RexApiRequest {
    pub(crate) request_id: String,
    pub(crate) method: String,
    #[serde(default, deserialize_with = "supplied_id")]
    pub(crate) session_id: Option<String>,
    #[serde(default, deserialize_with = "supplied_id")]
    pub(crate) block_id: Option<String>,
    #[serde(default)]
    pub(crate) args: Value,
}

fn default_stroke() -> f32 {
    1.5
}

fn default_gap() -> f32 {
    6.0
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum UiNode {
    Row {
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default)]
        pad: f32,
        #[serde(default)]
        align: Align,
        #[serde(default)]
        justify: Justify,
        #[serde(default)]
        wrap: bool,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Col {
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default)]
        pad: f32,
        #[serde(default)]
        align: Align,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Scroll {
        #[serde(default)]
        max_height: Option<f32>,
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Grid {
        #[serde(default = "default_columns")]
        columns: usize,
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Card {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        tone: Tone,
        #[serde(default = "default_gap")]
        pad: f32,
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default)]
        on_click: Option<UiAction>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Code(super::source::CodeExcerpt),
    Spacer,
    Divider {
        #[serde(default)]
        vertical: bool,
    },
    Text {
        value: String,
        #[serde(default)]
        size: Option<f32>,
        #[serde(default)]
        weight: TextWeight,
        #[serde(default)]
        mono: bool,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "default_true")]
        truncate: bool,
    },
    Pill {
        text: String,
        #[serde(default)]
        subtext: Option<String>,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        dot: bool,
        #[serde(default)]
        tooltip: Option<String>,
        #[serde(default)]
        on_click: Option<UiAction>,
    },
    Dot {
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        color: Option<String>,
        #[serde(default = "default_dot_size")]
        size: f32,
    },
    Progress {
        value: f32,
        #[serde(default)]
        width: Option<f32>,
        #[serde(default = "default_progress_height")]
        height: f32,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        label: Option<String>,
    },
    Sparkline {
        values: Vec<f32>,
        #[serde(default = "default_spark_width")]
        width: f32,
        #[serde(default = "default_spark_height")]
        height: f32,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        color: Option<String>,
    },
    Button {
        label: String,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        compact: bool,
        #[serde(default)]
        tooltip: Option<String>,
        #[serde(default)]
        on_click: Option<UiAction>,
    },
    Toggle {
        label: String,
        checked: bool,
        #[serde(default)]
        on_toggle: Option<UiAction>,
    },
    Input {
        id: String,
        #[serde(default)]
        value: String,
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        on_change: Option<UiAction>,
        #[serde(default)]
        on_submit: Option<UiAction>,
    },
    Select {
        id: String,
        options: Vec<SelectOption>,
        #[serde(default)]
        selected: Option<String>,
        #[serde(default)]
        on_select: Option<UiAction>,
    },
    Split(super::workbench::Split),
    Ledger(super::workbench::Ledger),
    Table {
        columns: Vec<String>,
        #[serde(default)]
        rows: Vec<Vec<String>>,
        #[serde(default)]
        empty: Option<String>,
    },
    List {
        #[serde(default)]
        items: Vec<ListItem>,
        #[serde(default)]
        empty: Option<String>,
    },
    Tabs {
        #[serde(default)]
        items: Vec<TabItem>,
    },
    Image {
        png_base64: PngImage,
        width: f32,
        height: f32,
        #[serde(default)]
        radius: f32,
    },
    Canvas {
        width: f32,
        height: f32,
        #[serde(default)]
        ops: Vec<DrawOp>,
    },
    Graph {
        id: String,
        height: f32,
        #[serde(default)]
        fill: bool,
        #[serde(flatten)]
        data: std::sync::Arc<super::graph::GraphData>,
        #[serde(default)]
        selected: Option<String>,
        #[serde(default)]
        on_select: Option<UiAction>,
    },
}

fn default_columns() -> usize {
    2
}

fn default_dot_size() -> f32 {
    8.0
}

fn default_progress_height() -> f32 {
    6.0
}

fn default_spark_width() -> f32 {
    64.0
}

fn default_spark_height() -> f32 {
    16.0
}

impl UiNode {
    pub(super) fn for_each_image<'a>(&'a self, visit: &mut impl FnMut(&'a PngImage)) {
        match self {
            Self::Split(split) => {
                for child in split.children() {
                    child.for_each_image(visit);
                }
            }
            Self::Row { children, .. }
            | Self::Col { children, .. }
            | Self::Scroll { children, .. }
            | Self::Grid { children, .. }
            | Self::Card { children, .. } => {
                for child in children {
                    child.for_each_image(visit);
                }
            }
            Self::Image { png_base64, .. } => visit(png_base64),
            _ => {}
        }
    }

    pub(crate) fn validate(&self) -> Result<usize> {
        let mut count = 0usize;
        let mut images = 0usize;
        self.visit(0, &mut count, &mut images)?;
        Ok(count)
    }

    fn visit(&self, depth: usize, count: &mut usize, images: &mut usize) -> Result<()> {
        ensure!(depth <= MAX_DEPTH, "UI tree exceeds max depth {MAX_DEPTH}");
        *count += 1;
        ensure!(*count <= MAX_NODES, "UI tree exceeds max nodes {MAX_NODES}");
        match self {
            Self::Row { children, .. }
            | Self::Col { children, .. }
            | Self::Scroll { children, .. }
            | Self::Grid { children, .. }
            | Self::Card { children, .. } => {
                for child in children {
                    child.visit(depth + 1, count, images)?;
                }
            }
            Self::Input { id, .. } => validate_control_id(id)?,
            Self::Select {
                id,
                options,
                selected,
                ..
            } => {
                validate_control_id(id)?;
                *count = count.saturating_add(options.len());
                ensure!(*count <= MAX_NODES, "UI tree exceeds max nodes {MAX_NODES}");
                let mut values = std::collections::HashSet::new();
                for option in options {
                    ensure!(
                        !option.value.is_empty() && values.insert(option.value.as_str()),
                        "select values must be nonempty and unique"
                    );
                }
                ensure!(
                    selected
                        .as_deref()
                        .is_none_or(|value| values.contains(value)),
                    "selected value is missing from options"
                );
            }
            Self::Split(split) => {
                split.validate()?;
                for child in split.children() {
                    child.visit(depth + 1, count, images)?;
                }
            }
            Self::Ledger(ledger) => {
                *count += ledger.validate()?;
                ensure!(*count <= MAX_NODES, "UI tree exceeds max nodes {MAX_NODES}");
            }
            Self::Table { columns, rows, .. } => {
                ensure!(!columns.is_empty(), "table needs at least one column");
                *count = count.saturating_add(columns.len());
                for row in rows {
                    ensure!(
                        row.len() == columns.len(),
                        "table row width must match columns"
                    );
                    *count = count.saturating_add(row.len() + 1);
                }
                ensure!(*count <= MAX_NODES, "UI tree exceeds max nodes {MAX_NODES}");
            }
            Self::List { items, .. } => {
                *count = count.saturating_add(items.len());
                ensure!(*count <= MAX_NODES, "UI tree exceeds max nodes {MAX_NODES}");
            }
            Self::Tabs { items } => {
                *count = count.saturating_add(items.len());
                ensure!(*count <= MAX_NODES, "UI tree exceeds max nodes {MAX_NODES}");
            }
            Self::Image {
                width,
                height,
                radius,
                ..
            } => {
                *images += 1;
                ensure!(
                    *images <= MAX_IMAGES_PER_TREE,
                    "UI tree exceeds max images {MAX_IMAGES_PER_TREE}"
                );
                ensure!(
                    (1.0..=1024.0).contains(width) && (1.0..=1024.0).contains(height),
                    "image width and height must be between 1 and 1024"
                );
                ensure!(radius.is_finite() && *radius >= 0., "invalid image radius");
            }
            Self::Graph {
                id,
                height,
                data,
                selected,
                ..
            } => {
                validate_control_id(id)?;
                ensure!((120.0..=1600.0).contains(height), "invalid graph height");
                data.validate(selected.as_deref())?;
                *count += data.item_count();
                ensure!(*count <= MAX_NODES, "UI tree exceeds max nodes {MAX_NODES}");
            }
            Self::Canvas { ops, width, height } => {
                ensure!(
                    width.is_finite()
                        && height.is_finite()
                        && *width >= 0.0
                        && *height >= 0.0
                        && *width <= 4096.0
                        && *height <= 4096.0,
                    "invalid canvas dimensions"
                );
                for op in ops {
                    let finite = match op {
                        DrawOp::Rect {
                            x, y, w, h, radius, ..
                        } => [x, y, w, h, radius].iter().all(|v| v.is_finite()),
                        DrawOp::Line {
                            x1,
                            y1,
                            x2,
                            y2,
                            width,
                            ..
                        } => [x1, y1, x2, y2, width].iter().all(|v| v.is_finite()),
                        DrawOp::Circle { cx, cy, r, .. } => {
                            [cx, cy, r].iter().all(|v| v.is_finite())
                        }
                    };
                    ensure!(finite, "invalid canvas coordinates");
                }
                *count = count.saturating_add(ops.len());
                ensure!(*count <= MAX_NODES, "UI tree exceeds max nodes {MAX_NODES}");
            }
            Self::Sparkline { values, .. } => {
                ensure!(values.len() <= 512, "sparkline exceeds 512 points");
            }
            Self::Progress { value, .. } => {
                ensure!(value.is_finite(), "progress value must be finite");
            }
            Self::Code(excerpt) => {
                *count += excerpt.validate()?;
                ensure!(*count <= MAX_NODES, "UI tree exceeds max nodes {MAX_NODES}");
            }
            Self::Spacer
            | Self::Divider { .. }
            | Self::Text { .. }
            | Self::Pill { .. }
            | Self::Dot { .. }
            | Self::Button { .. }
            | Self::Toggle { .. } => {}
        }
        Ok(())
    }
}

pub(super) fn validate_control_id(id: &str) -> Result<()> {
    ensure!(
        !id.trim().is_empty() && id.len() <= 128 && !id.chars().any(char::is_control),
        "invalid UI control id"
    );
    Ok(())
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum HostToPlugin {
    Hello {
        api_version: u32,
        plugin_id: String,
        state: Value,
        config: Value,
    },
    Event {
        kind: String,
        data: Value,
    },
    UiEvent {
        surface_id: String,
        #[serde(flatten, skip_serializing_if = "Option::is_none")]
        target: Option<BlockTarget>,
        event: String,
        payload: Value,
    },
    BlockEvent {
        block_id: String,
        session_id: String,
        kind: String,
        data: Value,
    },
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum PluginToHost {
    Render {
        surface_id: String,
        #[serde(flatten)]
        target: RenderTarget,
        tree: UiNode,
    },
    Clear {
        surface_id: String,
        #[serde(flatten)]
        target: RenderTarget,
    },
    RexApi(RexApiRequest),
    RexAction {
        action: String,
        #[serde(default)]
        args: Value,
    },
    SurfaceControl {
        surface_id: String,
        action: SurfaceControlAction,
        #[serde(default)]
        title: Option<String>,
    },
    Notify {
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        tone: Tone,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SurfaceControlAction {
    Open,
    Close,
    Focus,
    SetTitle,
}

pub(crate) fn parse_message(line: &str) -> Result<PluginToHost> {
    ensure!(
        line.len() <= MAX_MESSAGE_BYTES,
        "plugin message exceeds {MAX_MESSAGE_BYTES} bytes"
    );
    let message: PluginToHost = deserialize_with_image_limit(line)?;
    if let PluginToHost::Render {
        surface_id, tree, ..
    } = &message
    {
        ensure!(!surface_id.trim().is_empty(), "surface_id cannot be empty");
        let _ = tree.validate()?;
    }
    if let PluginToHost::RexAction { action, .. } = &message
        && action.trim().is_empty()
    {
        bail!("rex_action cannot be empty");
    }
    if let PluginToHost::RexApi(request) = &message {
        validate_control_id(&request.request_id)?;
        ensure!(
            request.block_id.is_none() || request.session_id.is_some(),
            "block calls require session_id"
        );
        ensure!(
            !request.method.is_empty()
                && request.method.len() <= 256
                && request
                    .method
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
                && !request.method.starts_with('.')
                && !request.method.ends_with('.')
                && !request.method.contains(".."),
            "invalid Rex API method"
        );
        ensure!(
            request.args.is_null() || request.args.is_object(),
            "rex_api args must be an object"
        );
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_partial_targets_and_wildcard_api_methods() {
        for fields in [
            json!({"block_id":"b"}),
            json!({"session_id":"s"}),
            json!({"session_id":"s","block_id":""}),
            json!({"session_id":null,"block_id":"b"}),
        ] {
            for kind in ["render", "clear"] {
                let mut message = fields.clone();
                message["type"] = json!(kind);
                message["surface_id"] = json!("pill");
                message["tree"] = json!({"type":"spacer"});
                assert!(parse_message(&message.to_string()).is_err());
            }
        }
        for method in [
            "org.example.counter.*",
            "*",
            ".read",
            "read.",
            "a..b",
            "has space",
            "a	",
        ] {
            let message = json!({"type":"rex_api","request_id":"one","method":method});
            assert!(parse_message(&message.to_string()).is_err());
        }
    }

    #[test]
    fn parses_interactive_controls_and_counts_table_cells() {
        let raw = r#"{"type":"render","surface_id":"panel","tree":{"type":"col","children":[
            {"type":"input","id":"filter","placeholder":"Filter","on_change":{"type":"plugin_event","event":"query"}},
            {"type":"select","id":"scope","options":[{"value":"all","label":"All"}],"selected":"all"},
            {"type":"table","columns":["Task","Status"],"rows":[["Build","Queued"]]}
        ]}}"#;
        let PluginToHost::Render { tree, .. } = parse_message(raw).unwrap() else {
            unreachable!()
        };
        assert_eq!(tree.validate().unwrap(), 10);
    }

    #[test]
    fn rejects_invalid_controls_and_excessive_table_cells_or_options() {
        for raw in [
            r#"{"type":"input","id":""}"#,
            r#"{"type":"select","id":"scope","options":[],"selected":"missing"}"#,
            r#"{"type":"table","columns":["Task","Status"],"rows":[["Build"]]}"#,
        ] {
            let node = serde_json::from_str::<UiNode>(raw).unwrap();
            assert!(node.validate().is_err());
        }
        let table = UiNode::Table {
            columns: vec!["Task".into()],
            rows: vec![vec!["Build".into()]; MAX_NODES],
            empty: None,
        };
        assert!(table.validate().is_err());
        let select = UiNode::Select {
            id: "scope".into(),
            options: (0..MAX_NODES)
                .map(|i| SelectOption {
                    value: i.to_string(),
                    label: i.to_string(),
                })
                .collect(),
            selected: None,
            on_select: None,
        };
        assert!(select.validate().is_err());
    }

    #[test]
    fn parses_block_target_and_rex_api_requests() {
        let raw = r#"{"type":"render","surface_id":"counter","block_id":"b","session_id":"s","tree":{"type":"spacer"}}"#;
        assert!(matches!(parse_message(raw).unwrap(), PluginToHost::Render {
            target: RenderTarget(Some(BlockTarget { block_id, session_id })), ..
        } if block_id == "b" && session_id == "s"));
        let raw = r#"{"type":"rex_api","request_id":"1","method":"add","block_id":"b","session_id":"s","args":{"amount":1}}"#;
        assert!(
            matches!(parse_message(raw).unwrap(), PluginToHost::RexApi(request) if request.method == "add")
        );
    }

    #[test]
    fn parses_and_validates_render_message() {
        let raw = r#"{"type":"render","surface_id":"pill","tree":{"type":"row","children":[{"type":"pill","text":"92%","tone":"ok","on_click":{"type":"open_popover","surface":"details"}},{"type":"sparkline","values":[0.1,0.5,0.9]}]}}"#;
        let parsed = parse_message(raw).unwrap();
        assert!(matches!(parsed, PluginToHost::Render { surface_id, .. } if surface_id == "pill"));
    }

    #[test]
    fn rejects_excessive_nesting_depth() {
        let mut node = UiNode::Spacer;
        for _ in 0..=MAX_DEPTH {
            node = UiNode::Col {
                gap: 0.0,
                pad: 0.0,
                align: Align::Start,
                children: vec![node],
            };
        }
        assert!(node.validate().is_err());
    }

    #[test]
    fn rejects_oversized_messages() {
        let giant = "a".repeat(MAX_MESSAGE_BYTES + 1);
        assert!(parse_message(&giant).is_err());
    }
}
