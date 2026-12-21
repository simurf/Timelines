//! Files handed to the app by the system: dropped on the Dock or Finder icon (macOS), dropped on
//! Timelines.exe (Windows), chosen with "Open With", or passed on the command line. Each hand-over
//! is kept as its own group so that one file opens in the viewer and several go to Batch convert.

use eframe::egui;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

struct Group {
    paths: Vec<PathBuf>,
    /// Picked up once this time has passed. Gathered groups wait a moment for more files.
    ready_at: Instant,
    gathering: bool,
}

static PENDING: Mutex<Vec<Group>> = Mutex::new(Vec::new());
static CTX: OnceLock<egui::Context> = OnceLock::new();

/// How long to wait for more files from the same "Open with" (Windows starts one process per file).
const GATHER: Duration = Duration::from_millis(600);

/// Queues a group of files and wakes the window so they are picked up on the next frame.
pub fn push(paths: Vec<PathBuf>) {
    add(paths, false);
}

/// Like `push`, but files arriving within a moment of each other are joined into one group.
#[allow(dead_code)]
pub fn push_gathered(paths: Vec<PathBuf>) {
    add(paths, true);
}

fn add(paths: Vec<PathBuf>, gather: bool) {
    if paths.is_empty() {
        return;
    }
    let now = Instant::now();
    {
        let mut pending = PENDING.lock().unwrap();
        match pending.last_mut() {
            Some(last) if gather && last.gathering && now < last.ready_at => {
                last.paths.extend(paths);
                last.ready_at = now + GATHER;
            }
            _ => pending.push(Group { paths, ready_at: if gather { now + GATHER } else { now }, gathering: gather }),
        }
    }
    wake();
}

fn wake() {
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
        if let Some(next) = PENDING.lock().unwrap().iter().map(|g| g.ready_at).min() {
            ctx.request_repaint_after(next.saturating_duration_since(Instant::now()));
        }
    }
}

/// Called once the window exists, so later hand-overs can wake it.
pub fn set_context(ctx: &egui::Context) {
    let _ = CTX.set(ctx.clone());
    wake();
}

/// The groups that are ready, in the order they came.
pub fn take() -> Vec<Vec<PathBuf>> {
    let now = Instant::now();
    let mut pending = PENDING.lock().unwrap();
    let ready = pending.iter().take_while(|g| g.ready_at <= now).count();
    let out = pending.drain(..ready).map(|g| g.paths).collect();
    if let (Some(ctx), Some(g)) = (CTX.get(), pending.first()) {
        ctx.request_repaint_after(g.ready_at.saturating_duration_since(now));
    }
    out
}
