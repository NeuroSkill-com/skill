// SPDX-License-Identifier: GPL-3.0-only
//! Copying text for other apps.

/// The system clipboard, kept for the app's life: on X11 what was copied
/// lasts only while the clipboard that copied it does.
pub fn copy(text: &str) -> bool {
    thread_local! {
        static BOARD: std::cell::RefCell<Option<arboard::Clipboard>> = const { std::cell::RefCell::new(None) };
    }
    BOARD.with(|b| {
        let mut b = b.borrow_mut();
        if b.is_none() {
            *b = arboard::Clipboard::new().ok();
        }
        b.as_mut().is_some_and(|c| c.set_text(text.to_string()).is_ok())
    })
}
