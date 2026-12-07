# threers changes made for skill (uncommitted in ../threers)

Changes made in `../threers` while improving the native app, for whoever
maintains threers to review and merge. Each is additive or a small edit; none
reformats a file. Each also has a line under `## [Unreleased]` in
`../threers/CHANGELOG.md`. The same files hold other uncommitted work that is
not from skill (post-processing, swipe, spell, captions, components, menu,
virtual keyboard): this list is only skill's part.

## threers-ui

| File | Change | Why |
|---|---|---|
| `src/fields.rs` | `set_field_measure`; `line_field` places the caret where a click lands, selects on drag (`Line::index_at`), selects the word on a double click and the line on a triple, extends on Shift-click (`set_shift_held`, set by the host from its window's modifiers); `click_tests` | lost when `text_field` became `line_field`; clicks always put the caret at the end |
| `src/input.rs` | `Input::show_focus`; `EventCx::modifiers` with `Input::set_modifiers` / `modifiers` (a key event sets them too) | focus put back after a rebuild shows its ring; a press knows Shift (Shift-click) |
| `src/pickers.rs` | `text_area` drawn a row at a time with `fields::Line` (caret and selection shown, which it had not), clicks as `line_field`'s; `text_area_clicks` test | the multi-line box showed no caret |
| `src/view/kit.rs` | `picker` and `segmented`: one Tab stop (the chosen option), arrow keys move the choice (`stop`, `arrows_choose`, as `radio_group`) | a row of 9 languages was 9 Tab stops |
| `src/view/kit.rs` | `slider_showing`: a slider with what its value stands for written beside it (a scrubber) | Raw Signal's position in a recording |
| `src/css.rs`, `src/style.rs` | `calc()` (`calc(100% / 3)`, `calc(8px * 2 + 4px)`, `calc(50% - 1px)`), with tests; `Length::PercentPlus(percent, px)` for a percentage and pixels, resolved by `Length::resolve` (every match on `Length` had a catch-all; layout goes through `resolve`) | `calc()` was a mistake (a panic in debug builds) |
| `src/input.rs`, `src/input/*.rs` | `Input`'s methods split by topic into `timers`, `drag`, `swipe`, `touch`, `scroll` child modules (moved code, private methods made `pub(super)`) | a 3718-line file |
| `src/fields.rs`, `src/pickers.rs` | `fields::TextPress`: the click, drag, double/triple-click and Shift-click handling `line_field` and `text_area` each had a copy of | duplicated code |
| `src/css/calc.rs` | `calc()` out of `css.rs`, now a recursive parser: brackets, `min()`, `max()`, `clamp()` of one unit (also on their own, in `css::length`) | file size; `calc()` gaps |
| `src/*/tests.rs` etc. | tests out of `layout.rs`, `css.rs`, `paint.rs`, `pickers.rs`, `view/kit_controls.rs` into files of their own; `depth.rs`'s widgets into `depth/widgets.rs` (`pub use`d) | file size |
| `src/pickers.rs`, `src/fields.rs` | `text_area` wraps long lines and its hint (`fields::wrap_rows`, `text_width`); its rows' column as tall as they are (`align-self: flex-start`) so the box scrolls | long lines ran off the box |
| `src/input.rs` | after autoscrolling, `tick` sends what holds the pointer a `PointerMove` where it rests; `autoscroll` returns whether it scrolled; `EventCx::new` `pub(crate)` (tests) | a drag past a text box's edge scrolled but did not select on |
| `src/pickers.rs` | `text_area`: Home/End to the row's ends, Page Up/Down by the rows shown (`rows_shown`) | wrapped rows |
| `src/pickers.rs` | `text_area`: Up/Down by drawn row with a kept x (`area_rows`, `row_of`), caret scrolled into view after a key or typing | wrapped lines made Up/Down jump a paragraph |
| `src/style.rs` | `Length` `#[non_exhaustive]` | new kinds stop being breaking changes |
| `src/fields.rs` | `set_shift_held` / `SHIFT_HELD` removed (unreleased; no callers); `TextPress::select_at` and `press_tests` | Shift comes with the press |
| `src/fields.rs` | `click_tests`: the 450 ms sleep before the Shift-click gone (its two presses are 35 points apart: never a double click) | a test that waited for nothing |
| `charts.rs`, `number_stepper.rs`, `rich_text_area/*`, `view.rs`, `view/kit*.rs`, `tests/reading_direction.rs` | clippy fixes: type aliases (`view::Action`, `Choose`, `ChooseOnce`, `fields::Measure`), `kit`'s tests moved after its items, a range `contains`, redundant closures and `mut`s; `Keymap`'s two identical Command-key branches made one | `cargo clippy -p threers-ui --all-targets` clean outside `damage.rs` |

## threers

| File | Change | Why |
|---|---|---|
| `src/renderer/window.rs` | `WindowRenderer::with_backend_lazy` (the scene's pipelines made on first draw, `Renderer::new_lazy`); `WgpuWindow::new` takes `lazy` | a UI-only window compiled 72+ pipelines before its first frame: up to 17 s on a build's first run |
| `src/renderer/headless.rs` | `HeadlessConfig::lazy` / `HeadlessBuilder::lazy`; `gpu_vendor`'s doc comment moved back onto it (it sat on `backend`) | the app's 3D head: first image 0.7 s → 0.1 s |
| `src/renderer/titlebar.rs` | `TitleBar::on_window_event`, `fit`, `fit_centred`, `press_at` | a drawn title bar centred on the window, with the system's controls |

Earlier (see the CHANGELOG): `overlay.rs` wide-line painting, virtual keyboard
fixes and `ui.rs` `drawn_points`.

## Open

- `Length` is now `#[non_exhaustive]`: code outside threers-ui matching it
  needs a `_` arm (none in this workspace or threers did).
- `virtual_keyboard.rs`, `components.rs`, `menu.rs`, `damage.rs` (with its
  clippy warnings and a broken doc link at `virtual_keyboard.rs:2493`) were
  left for their author.
