use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

static STARTUP: OnceLock<Option<Instant>> = OnceLock::new();
static FRAMES: OnceLock<bool> = OnceLock::new();

pub(crate) fn start() {
    let started = Instant::now();
    STARTUP
        .set(enabled("REXORZ_TRACE_STARTUP").then_some(started))
        .ok();
    FRAMES.set(enabled("REXORZ_TRACE_FRAMES")).ok();
    if STARTUP.get().is_some_and(Option::is_some) {
        eprintln!("rexorz startup t_main_start 0 us");
    }
}

fn enabled(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| value == "1")
}

pub(crate) fn mark(name: &str) {
    if let Some(Some(start)) = STARTUP.get() {
        eprintln!("rexorz startup {name} {} us", start.elapsed().as_micros());
    }
}

pub(crate) fn first(name: &str, seen: &AtomicBool) {
    if STARTUP.get().is_some_and(Option::is_some) && !seen.swap(true, Ordering::Relaxed) {
        mark(name);
    }
}

pub(crate) fn begin_frame() -> Option<Instant> {
    (FRAMES.get() == Some(&true)).then(Instant::now)
}

pub(crate) fn end_frame(start: Option<Instant>) {
    if let Some(start) = start {
        eprintln!("rexorz frame grid {} us", start.elapsed().as_micros());
    }
}
