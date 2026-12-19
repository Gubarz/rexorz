//! Linux desktop accessibility and type preferences used by the System choices.
use gpui::{App, Global};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

static ENABLED: AtomicBool = AtomicBool::new(true);
static SCALE: AtomicU32 = AtomicU32::new(1f32.to_bits());
const SCHEMA: &str = "org.gnome.desktop.interface";

#[derive(Clone, Default)]
struct Monitor(Arc<Mutex<(bool, Option<Child>)>>);
impl Global for Monitor {}

impl Monitor {
    fn stop(&self) {
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        state.0 = true;
        if let Some(child) = state.1.as_mut() {
            let _ = child.kill();
        }
    }
}
pub(crate) fn animations_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}
pub(super) fn text_scale() -> f32 {
    static ENV_SCALE: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    let override_scale = *ENV_SCALE.get_or_init(|| {
        std::env::var("GDK_DPI_SCALE")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|scale| scale.is_finite() && *scale > 0.)
    });
    override_scale.unwrap_or_else(|| f32::from_bits(SCALE.load(Ordering::Relaxed)))
}
fn apply(key: &str, value: &str) -> bool {
    match key {
        "enable-animations" => value
            .parse::<bool>()
            .is_ok_and(|n| ENABLED.swap(n, Ordering::Relaxed) != n),
        "text-scaling-factor" => value
            .parse::<f32>()
            .ok()
            .filter(|n| n.is_finite() && *n > 0.)
            .is_some_and(|n| SCALE.swap(n.to_bits(), Ordering::Relaxed) != n.to_bits()),
        _ => false,
    }
}

pub(crate) fn init(cx: &mut App) {
    if cx.has_global::<Monitor>() {
        return;
    }
    let monitor = Monitor::default();
    cx.set_global(monitor.clone());
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let Ok(mut child) = Command::new("gsettings")
            .args(["monitor", SCHEMA])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return;
        };
        {
            let mut state = monitor.0.lock().unwrap_or_else(|error| error.into_inner());
            if state.0 {
                let _ = child.kill();
                drop(state);
                let _ = child.wait();
                return;
            }
            state.1 = Some(child);
        }
        for key in ["enable-animations", "text-scaling-factor"] {
            if let Ok(output) = Command::new("gsettings")
                .args(["get", SCHEMA, key])
                .output()
                && output.status.success()
                && apply(key, String::from_utf8_lossy(&output.stdout).trim())
            {
                let _ = sender.try_send(());
            }
        }
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some((key, val)) = line.split_once(':')
                && apply(key, val.trim())
            {
                let _ = sender.try_send(());
            }
        }
        let child = monitor
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .1
            .take();
        if let Some(mut child) = child {
            let _ = child.wait();
        }
    });
    cx.spawn(async move |cx| {
        while receiver.recv().await.is_ok() {
            if cx.update(|cx| cx.refresh_windows()).is_err() {
                break;
            }
        }
    })
    .detach();
    cx.on_app_quit(|cx| {
        cx.global::<Monitor>().stop();
        std::future::ready(())
    })
    .detach();
}
