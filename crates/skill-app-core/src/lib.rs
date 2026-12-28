// SPDX-License-Identifier: GPL-3.0-only
//! What skill-app's pages are written against, and nothing that knows a page:
//! the [`shell::Shell`] (each page's state kept by type), [`pages::Action`] and
//! [`pages::PageMsg`], the [`pages::Route`]s, the daemon client, the widgets
//! and the language. Pages start with `use crate::prelude::*;`.
//!
//! The pages are crates of their own (`skill-app-settings`,
//! `skill-app-pages`) that re-export these modules at the same paths, so a
//! page's `crate::daemon` is this one's; `skill-app` puts them together.

pub mod clipboard;
pub mod daemon;
pub mod events;
pub mod files;
pub mod format;
pub mod i18n;
pub mod markdown;
pub mod pages;
pub mod paint;
pub mod photos;
pub mod prelude;
pub mod shell;
pub mod single;
pub mod updater;
pub mod widgets;
