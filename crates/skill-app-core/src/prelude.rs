// SPDX-License-Identifier: GPL-3.0-only
//! What a page is written with, in one import: `use crate::prelude::*;`.
//! The shell and its actions, the daemon's requests, the language, the app's
//! widgets and threers' view kit as the pages use them. Anything rarer is
//! imported where it is used.

pub use serde_json::{Value, json};
pub use threers::ui::binding::Binding;
pub use threers::ui::components::ButtonKind;
pub use threers::ui::environment::Token;
pub use threers::ui::view::{
    Edge, HorizontalAlignment, VerticalAlignment, button, hstack, inset_group, text, text_field, title_bar, vstack,
};
pub use threers::ui::{NodeId, Role, Semantics, Ui};

pub use crate::daemon::{Fetch, Fetched, Request};
pub use crate::i18n::{t, tf, tp};
pub use crate::page_state;
pub use crate::pages::{Action, PageMsg, Route};
pub use crate::shell::Shell;
pub use crate::widgets::{
    self, El, Tone, act, choices_el, dot_el, end_row_el, flow_el, muted_el, note_el, number_el, row_el, setting_el,
    small_el, toggle_el,
};

/// A page's `state` and `state_mut`: its [`State`](Shell::page) in the
/// shell. In the page's module, after its `State`.
#[macro_export]
macro_rules! page_state {
    () => {
        /// This page's state in the shell.
        pub fn state(s: &$crate::shell::Shell) -> &State {
            s.page()
        }

        /// The same, to change.
        pub fn state_mut(s: &mut $crate::shell::Shell) -> &mut State {
            s.page_mut()
        }
    };
}
