// SPDX-License-Identifier: GPL-3.0-only
//! Each tab's icon in the sidebar: the web app's (24 × 24, stroked),
//! as SVG markup for `threers::ui::view::icon`.

use super::Tab;

/// Each tab's tile, in the system's colours by what the tab is about.
pub fn colour(tab: Tab) -> &'static str {
    match tab {
        Tab::Devices | Tab::Exg | Tab::Permissions | Tab::Lsl | Tab::Signal => "#0071e3",
        Tab::Calibration | Tab::Embeddings | Tab::Umap => "#8944ab",
        Tab::Sleep | Tab::Screenshots => "#5856d6",
        Tab::Llm | Tab::Activity | Tab::Extensions => "#248a3d",
        Tab::Tts | Tab::Goals => "#e0245e",
        Tab::Tools | Tab::Hooks => "#c75300",
        Tab::Appearance | Tab::Clients => "#0e7f9b",
        Tab::Shortcuts | Tab::Updates | Tab::Tokens | Tab::Settings | Tab::Validation => "#6e6e73",
        Tab::Terminal => "#3a3a3c",
    }
}

pub fn of(tab: Tab) -> &'static str {
    match tab {
        Tab::Goals => {
            r#"<circle cx="12" cy="12" r="10"/><circle cx="12" cy="12" r="6"/><circle cx="12" cy="12" r="2"/>"#
        }
        Tab::Devices => r#"<path d="M22 12h-4l-3 9L9 3l-3 9H2"/>"#,
        Tab::Exg => r#"<path d="M2 12h2l3-7 4 14 4-14 3 7h2"/><circle cx="12" cy="12" r="1"/>"#,
        Tab::Lsl => r#"<path d="M4 6h4v12H4zM10 3h4v18h-4zM16 8h4v8h-4"/>"#,
        Tab::Sleep => r#"<path d="M21 12.79A9 9 0 1 1 11.21 3a7 7 0 0 0 9.79 9.79z"/>"#,
        Tab::Calibration => {
            r#"<path d="M12 2v4M12 18v4M4.93 4.93l2.83 2.83M16.24 16.24l2.83 2.83M2 12h4M18 12h4M4.93 19.07l2.83-2.83M16.24 7.76l2.83-2.83"/><circle cx="12" cy="12" r="3"/>"#
        }
        Tab::Tts => {
            r#"<path d="M12 1a3 3 0 0 0-3 3v8a3 3 0 0 0 6 0V4a3 3 0 0 0-3-3z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2M12 19v4M8 23h8"/>"#
        }
        Tab::Llm => r#"<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>"#,
        Tab::Tools => {
            r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/>"#
        }
        Tab::Clients => r#"<rect x="6" y="2" width="12" height="20" rx="2"/><path d="M11 18h2"/>"#,
        Tab::Embeddings => {
            r#"<circle cx="12" cy="12" r="2"/><circle cx="4" cy="6" r="2"/><circle cx="20" cy="6" r="2"/><circle cx="4" cy="18" r="2"/><circle cx="20" cy="18" r="2"/><path d="m6 6.5 4 4.5M14 6.5l-2 4M18 7l-4 4.5M6 17l4-4.5M14 17.5l2-4M18 17l-4-4.5"/>"#
        }
        Tab::Hooks => {
            r#"<path d="M10 13a5 5 0 0 1 0-7l1.5-1.5a5 5 0 0 1 7 7L17 13"/><path d="M14 11a5 5 0 0 1 0 7L12.5 19.5a5 5 0 1 1-7-7L7 11"/>"#
        }
        Tab::Activity => r#"<path d="M4 21V13M12 21V4M20 21v-5"/>"#,
        Tab::Terminal => r#"<polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/>"#,
        Tab::Extensions => {
            r#"<path d="M12 2L2 7l10 5 10-5-10-5z"/><path d="M2 17l10 5 10-5"/><path d="M2 12l10 5 10-5"/>"#
        }
        Tab::Appearance => {
            r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"/>"#
        }
        Tab::Settings => {
            r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>"#
        }
        Tab::Shortcuts => {
            r#"<rect x="2" y="5" width="20" height="14" rx="2"/><path d="M6 9h.01M10 9h.01M14 9h.01M18 9h.01M6 12h.01M10 12h.01M14 12h.01M18 12h.01M8 15.5h8"/>"#
        }
        Tab::Umap => {
            r#"<circle cx="6" cy="18" r="2"/><circle cx="18" cy="6" r="2"/><circle cx="6" cy="6" r="2"/><circle cx="18" cy="18" r="2"/><circle cx="12" cy="12" r="2"/><path d="M6 8v6M18 8v6M8 6h6M8 18h6"/>"#
        }
        Tab::Updates => {
            r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/>"#
        }
        Tab::Permissions => {
            r#"<rect x="3" y="11" width="18" height="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>"#
        }
        Tab::Screenshots => {
            r#"<rect x="3" y="3" width="18" height="18" rx="2" ry="2"/><circle cx="8.5" cy="8.5" r="1.5"/><path d="m21 15-5-5L5 21"/>"#
        }
        Tab::Tokens => {
            r#"<rect x="3" y="11" width="18" height="11" rx="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/><circle cx="12" cy="16" r="1"/>"#
        }
        Tab::Validation => r#"<path d="M9 12l2 2 4-4"/><circle cx="12" cy="12" r="10"/>"#,
        Tab::Signal => r#"<path d="M2 12h3l2-6 3 12 3-9 2 6 2-3h5"/>"#,
    }
}
