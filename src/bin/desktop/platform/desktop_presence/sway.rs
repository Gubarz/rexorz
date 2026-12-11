//! Sway implements hiding through its scratchpad. Other Wayland compositors
//! receive the standard xdg_toplevel minimize and activation requests.
use serde_json::Value;
use std::{
    env,
    io::{Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};

#[derive(Clone)]
pub(super) struct Placement {
    id: u64,
    workspace: String,
    floating: bool,
    focused: bool,
    scratch: bool,
}

fn ipc(kind: u32, payload: &str) -> Option<Value> {
    let socket = env::var_os("SWAYSOCK")?;
    let mut stream = UnixStream::connect(socket).ok()?;
    let timeout = Some(Duration::from_millis(350));
    stream.set_read_timeout(timeout).ok()?;
    stream.set_write_timeout(timeout).ok()?;
    let mut header = [0; 14];
    header[..6].copy_from_slice(b"i3-ipc");
    header[6..10].copy_from_slice(&(payload.len() as u32).to_ne_bytes());
    header[10..].copy_from_slice(&kind.to_ne_bytes());
    stream.write_all(&header).ok()?;
    stream.write_all(payload.as_bytes()).ok()?;
    stream.read_exact(&mut header).ok()?;
    if &header[..6] != b"i3-ipc" || u32::from_ne_bytes(header[10..].try_into().ok()?) != kind {
        return None;
    }
    let size = u32::from_ne_bytes(header[6..10].try_into().ok()?) as usize;
    if size > 16 * 1024 * 1024 {
        return None;
    }
    let mut data = vec![0; size];
    stream.read_exact(&mut data).ok()?;
    serde_json::from_slice(&data).ok()
}

fn owned(node: &Value, workspace: &str, floating: bool, result: &mut Vec<Placement>) {
    let workspace = if node["type"] == "workspace" {
        node["name"].as_str().unwrap_or("")
    } else {
        workspace
    };
    if node["pid"].as_u64() == Some(u64::from(std::process::id()))
        && let Some(id) = node["id"].as_u64()
    {
        result.push(Placement {
            id,
            workspace: workspace.into(),
            floating,
            focused: node["focused"] == true,
            scratch: workspace == "__i3_scratch",
        });
    }
    for (group, is_float) in [("nodes", floating), ("floating_nodes", true)] {
        if let Some(children) = node[group].as_array() {
            for child in children {
                owned(child, workspace, is_float, result);
            }
        }
    }
}

fn command(id: u64, cmd: &str) -> bool {
    ipc(0, &format!("[con_id={id}] {cmd}")).is_some_and(|v| v[0]["success"] == true)
}

fn restore(place: &Placement) -> bool {
    // Use the current workspace if a name contains Sway command syntax.
    let name = &place.workspace;
    let target = if name.is_empty()
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\'' | '\\' | ';' | ',' | '$' | '[' | ']'))
    {
        "current".into()
    } else {
        format!("\"{name}\"")
    };
    if !command(place.id, &format!("move container to workspace {target}")) {
        return false;
    }
    if !place.floating {
        command(place.id, "floating disable");
    }
    true
}

pub(super) fn switch(toggle: bool, saved: &mut Vec<Placement>) -> bool {
    if env::var_os("WAYLAND_DISPLAY").is_none() || env::var_os("SWAYSOCK").is_none() {
        return false;
    }
    let Some(tree) = ipc(4, "") else { return false };
    let mut windows = Vec::new();
    owned(&tree, "", false, &mut windows);
    if windows.is_empty() {
        saved.clear();
        return false;
    }
    if toggle && windows.iter().any(|w| w.focused && !w.scratch) {
        // A window raised manually from the scratchpad can be hidden again.
        saved.retain(|p| windows.iter().any(|w| w.id == p.id && w.scratch));
        for w in windows.into_iter().filter(|w| !w.scratch) {
            if command(w.id, "move scratchpad") {
                saved.push(w);
            }
        }
        return !saved.is_empty();
    }
    let previous = saved
        .iter()
        .find(|w| w.focused)
        .or(saved.first())
        .map(|w| w.id);
    saved.retain(|w| windows.iter().any(|p| p.id == w.id && p.scratch) && !restore(w));
    let target = previous.or_else(|| windows.iter().find(|w| !w.scratch).map(|w| w.id));
    target.is_some_and(|id| command(id, "focus"))
}
