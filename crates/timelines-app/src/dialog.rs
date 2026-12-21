//! Open and save dialogs that never hold up the event loop.
//!
//! rfd's blocking dialogs (`FileDialog::pick_file` and friends) run a nested modal loop from
//! inside egui's update. On macOS, dragging anything over the window while that loop runs makes
//! winit re-enter its event handler, which it can't, and the app aborts. So every dialog here is
//! rfd's async kind instead: a sheet on the window on macOS, its own thread on Windows. The
//! answer comes back on a later frame through [`Dialog::take`].

use eframe::egui;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

/// Set while any dialog is up, so a second one can't open on top of it.
static OPEN: AtomicBool = AtomicBool::new(false);

/// What the dialog asks for.
pub enum Kind {
    File,
    Files,
    Folder,
    Save,
}

/// One dialog at a time for a part of the app. `P` says what the answer is for.
pub struct Dialog<P> {
    pending: Option<(P, Receiver<Vec<PathBuf>>)>,
}

impl<P> Default for Dialog<P> {
    fn default() -> Self {
        Dialog { pending: None }
    }
}

/// Clears [`OPEN`] when the dialog's thread ends, however it ends.
struct Closed;

impl Drop for Closed {
    fn drop(&mut self) {
        OPEN.store(false, Ordering::SeqCst);
    }
}

impl<P> Dialog<P> {
    /// Shows the dialog and returns at once. Does nothing if a dialog is already open.
    pub fn open(&mut self, ctx: &egui::Context, purpose: P, kind: Kind, d: rfd::AsyncFileDialog) {
        if self.pending.is_some() || OPEN.swap(true, Ordering::SeqCst) {
            return;
        }
        // These calls must happen here on the main thread: on macOS they put the sheet up now.
        let one = |h: Option<rfd::FileHandle>| h.map(|h| vec![h.path().to_path_buf()]).unwrap_or_default();
        let many = |h: Option<Vec<rfd::FileHandle>>| h.map(|v| v.iter().map(|h| h.path().to_path_buf()).collect()).unwrap_or_default();
        let fut: Pin<Box<dyn Future<Output = Vec<PathBuf>> + Send>> = match kind {
            Kind::File => {
                let f = d.pick_file();
                Box::pin(async move { one(f.await) })
            }
            Kind::Files => {
                let f = d.pick_files();
                Box::pin(async move { many(f.await) })
            }
            Kind::Folder => {
                let f = d.pick_folder();
                Box::pin(async move { one(f.await) })
            }
            Kind::Save => {
                let f = d.save_file();
                Box::pin(async move { one(f.await) })
            }
        };
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let closed = Closed;
            let r = block_on(fut);
            drop(closed);
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.pending = Some((purpose, rx));
    }

    /// The paths chosen, once the dialog has closed. `None` while it is open, when nothing is
    /// open, or when it was cancelled.
    pub fn take(&mut self) -> Option<(P, Vec<PathBuf>)> {
        let (_, rx) = self.pending.as_ref()?;
        match rx.try_recv() {
            Err(TryRecvError::Empty) => None,
            Ok(paths) => {
                let (p, _) = self.pending.take()?;
                (!paths.is_empty()).then_some((p, paths))
            }
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                None
            }
        }
    }
}

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs a future to the end on this thread.
fn block_on<T>(mut fut: Pin<Box<dyn Future<Output = T> + Send>>) -> T {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}
