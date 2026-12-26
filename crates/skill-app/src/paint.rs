// SPDX-License-Identifier: GPL-3.0-only
//! Pictures drawn off the UI's thread: the 3D views (the head, the UMAP
//! clouds) take tens of milliseconds a picture, and the UI's thread only
//! puts pictures up. A view asks for one with [`request`]; a worker of its
//! lane draws it (the latest asked, the rest dropped: a drag asks for many)
//! into the asking window's [`Outbox`] (each window has its own tree, and
//! another's node ids mean nothing in it); [`apply`], at that shell's next
//! update, sets it on the node if the node is still there. While one is
//! coming, [`busy`] says so, and the shell updates again shortly.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use threers::ui::NodeId;
use threers::ui::image::{Image, ImageRef};

/// A window's pictures drawn and not yet put up.
pub type Outbox = Arc<Mutex<Vec<(NodeId, ImageRef)>>>;

/// What draws a picture's RGBA (`None`: nothing).
type Draw = Box<dyn FnOnce() -> Option<Vec<u8>> + Send>;

/// A picture asked for: whose, which node, its size, what draws it.
type Job = (Outbox, NodeId, u32, u32, Draw);

/// One lane's next job (the latest asked) and its worker's wake-up.
struct Lane {
    next: Mutex<Option<Job>>,
    asked: Condvar,
}

/// Jobs asked and not yet drawn (or dropped).
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// The lane called `name`, its worker started the first time.
fn lane(name: &'static str) -> Option<Arc<Lane>> {
    static LANES: OnceLock<Mutex<HashMap<&'static str, Arc<Lane>>>> = OnceLock::new();
    let mut lanes = LANES.get_or_init(Default::default).lock().ok()?;
    if let Some(l) = lanes.get(name) {
        return Some(l.clone());
    }
    let l = Arc::new(Lane {
        next: Mutex::new(None),
        asked: Condvar::new(),
    });
    let worker = l.clone();
    std::thread::Builder::new()
        .name(format!("paint-{name}"))
        .spawn(move || {
            loop {
                let job = {
                    let Ok(mut next) = worker.next.lock() else { return };
                    loop {
                        if let Some(job) = next.take() {
                            break job;
                        }
                        let Ok(n) = worker.asked.wait(next) else { return };
                        next = n;
                    }
                };
                let (outbox, node, w, h, draw) = job;
                let picture = draw().and_then(|rgba| Image::new(w, h, rgba).ok());
                if let (Some(p), Ok(mut l)) = (&picture, last().lock()) {
                    l.insert(name, p.clone());
                }
                if let (Some(p), Ok(mut out)) = (picture, outbox.lock()) {
                    // (one for a node is enough: the latest)
                    out.retain(|(n, _)| *n != node);
                    out.push((node, p));
                }
                WAITING.fetch_sub(1, Ordering::SeqCst);
            }
        })
        .ok()?;
    lanes.insert(name, l.clone());
    Some(l)
}

/// Draw a `w`×`h` picture with `draw` on lane `name`'s worker, for `node`
/// of the window whose outbox is `outbox`. One asked before it on the lane
/// and not yet begun is dropped.
pub fn request(
    outbox: &Outbox,
    name: &'static str,
    node: NodeId,
    w: u32,
    h: u32,
    draw: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
) {
    let Some(l) = lane(name) else { return };
    let Ok(mut next) = l.next.lock() else { return };
    if next.replace((outbox.clone(), node, w, h, Box::new(draw))).is_none() {
        WAITING.fetch_add(1, Ordering::SeqCst);
    }
    l.asked.notify_one();
}

/// The window's pictures drawn since, set on their nodes (those still
/// there). Whether any was.
pub fn apply(outbox: &Outbox, ui: &mut threers::ui::Ui) -> bool {
    let drawn = match outbox.lock() {
        Ok(mut out) if !out.is_empty() => std::mem::take(&mut *out),
        _ => return false,
    };
    let mut any = false;
    let window = Arc::as_ptr(outbox) as usize;
    for (node, picture) in drawn {
        if ui.contains(node) {
            ui.set_image(node, picture);
            any = true;
        }
        // (drawn: its spinner goes)
        if let Some(over) = COVERS.with(|c| c.borrow_mut().remove(&(window, node)))
            && ui.contains(over)
        {
            ui.remove(over);
        }
    }
    any
}

/// A picture is being drawn (or waits to be).
pub fn busy() -> bool {
    WAITING.load(Ordering::SeqCst) > 0
}

/// A picture to hold a new node's place till its own is drawn: the last
/// one lane `name` drew at `w`×`h` (the head with its electrodes' old
/// colours, a moment before the new), else a clear one, so a view made
/// again does not flash empty. Whether it is the clear one (nothing to show
/// yet: [`cover`] it with a spinner).
pub fn placeholder(name: &'static str, w: u32, h: u32) -> Option<(ImageRef, bool)> {
    let last = last()
        .lock()
        .ok()
        .and_then(|l| l.get(name).filter(|p| p.width == w && p.height == h).cloned());
    match last {
        Some(p) => Some((p, false)),
        None => blank(w, h).map(|p| (p, true)),
    }
}

thread_local! {
    /// The spinners over pictures not drawn yet: (window, picture) → spinner.
    static COVERS: std::cell::RefCell<HashMap<(usize, NodeId), NodeId>> = Default::default();
}

/// A spinner over `host` (positioned: relative) till `picture`'s first
/// drawing lands, named `label`.
pub fn cover(outbox: &Outbox, ui: &mut threers::ui::Ui, host: NodeId, picture: NodeId, label: &str) {
    use threers::ui::indicators::{PlainKind, PlainStyle, progress_view};
    let over = ui.add_box(
        host,
        threers::style! { position: absolute; left: 0px; top: 0px; width: 100%; height: 100%; display: flex; align-items: center; justify-content: center; },
    );
    progress_view(ui, over, label, PlainStyle::new(PlainKind::Spokes).size(24.0), None);
    COVERS.with(|c| c.borrow_mut().insert((Arc::as_ptr(outbox) as usize, picture), over));
}

/// Each lane's last picture.
fn last() -> &'static Mutex<HashMap<&'static str, ImageRef>> {
    static LAST: OnceLock<Mutex<HashMap<&'static str, ImageRef>>> = OnceLock::new();
    LAST.get_or_init(Default::default)
}

/// An empty (clear) picture of `w`×`h`.
pub fn blank(w: u32, h: u32) -> Option<ImageRef> {
    Image::new(w, h, vec![0; w as usize * h as usize * 4]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lane draws the latest asked (one asked over is dropped), and the
    /// picture lands on its node, in its own window's outbox only.
    #[test]
    fn the_latest_picture_lands_on_its_node() {
        assert_eq!(
            placeholder("test", 2, 2).map(|p| (p.0.rgba[0], p.1)),
            Some((0, true)),
            "clear before any"
        );
        let mut ui = threers::ui::Ui::new();
        let root = ui.root();
        let node = ui.add_image(root, threers::style! { width: 4px; }, blank(2, 2).unwrap());
        let (outbox, other) = (Outbox::default(), Outbox::default());
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        // (the first holds the worker, so the next two wait: only the last is drawn)
        request(&outbox, "test", node, 2, 2, move || {
            gate_rx.recv().ok();
            Some(vec![1; 16])
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        request(&outbox, "test", node, 2, 2, || Some(vec![2; 16]));
        request(&outbox, "test", node, 2, 2, || Some(vec![3; 16]));
        gate_tx.send(()).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut seen = vec![];
        while std::time::Instant::now() < until && seen.last() != Some(&3) {
            assert!(!apply(&other, &mut ui), "another window's outbox is empty");
            if apply(&outbox, &mut ui)
                && let threers::ui::NodeKind::Image { image } = ui.kind(node)
            {
                seen.push(image.rgba[0]);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!seen.contains(&2), "the one asked over was dropped: {seen:?}");
        assert_eq!(seen.last(), Some(&3), "{seen:?}");
        // A view made again starts from it, at that size only.
        assert_eq!(placeholder("test", 2, 2).map(|p| (p.0.rgba[0], p.1)), Some((3, false)));
        assert_eq!(placeholder("test", 4, 4).map(|p| p.1), Some(true));
    }
}
