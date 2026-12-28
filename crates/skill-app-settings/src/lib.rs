// SPDX-License-Identifier: GPL-3.0-only
//! skill-app's Settings page, every tab, and the montage screen it opens.
//! Written against `skill-app-core`, whose modules are re-exported at the
//! same paths (`crate::daemon`, `crate::pages::Action`).

pub use skill_app_core::{
    clipboard, daemon, events, files, format, i18n, markdown, page_state, paint, photos, prelude, shell, single,
    updater, widgets,
};

pub mod pages {
    pub use skill_app_core::pages::*;

    pub mod montage;
    pub mod settings;
}
