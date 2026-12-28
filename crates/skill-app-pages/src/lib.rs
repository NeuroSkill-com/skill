// SPDX-License-Identifier: GPL-3.0-only
//! skill-app's screens but Settings. Written against `skill-app-core` (and
//! Settings, which some open), re-exported at the same paths.

pub use skill_app_core::{
    clipboard, daemon, events, files, format, i18n, markdown, page_state, paint, photos, prelude, shell, single,
    updater, widgets,
};

pub mod pages {
    pub use skill_app_core::pages::*;
    pub use skill_app_settings::pages::{montage, settings};

    pub mod ask_dropdown;
    pub mod calibration_run;
    pub mod chat;
    pub mod chat_settings;
    pub mod compare;
    pub mod dashboard;
    pub mod downloads;
    pub mod focus_timer;
    pub mod head3d;
    pub mod help;
    pub mod help_electrodes;
    pub mod help_refs;
    pub mod history;
    pub mod label_entry;
    pub mod labels;
    pub mod live_devices;
    pub mod live_now;
    pub mod onboarding;
    pub mod scatter3d;
    pub mod search;
    pub mod ssvep;
    pub mod umap;
    pub mod virtual_devices;
    pub mod whats_new;
}
