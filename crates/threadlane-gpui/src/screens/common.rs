//! Shared presentational building blocks for all screens.
//!
//! Panel headers, empty states, and section labels were hand-rolled in every
//! screen with slightly different signatures. Use these helpers for new UI so
//! the app keeps one visual language; migrate old call sites opportunistically.
//! All helpers are pixel-faithful to the patterns they replace (no restyle).

use gpui::*;

/// Muted uppercase section label (`INPUT ARGUMENTS`, `SUMMARY`, …).
pub fn section_label(label: &str, muted: Hsla) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(muted)
        .child(label.to_string())
}

/// Full-size centered muted message. Pass a leading element (e.g. a spinner)
/// to render it above the message, preserving the previous call-site order.
pub fn centered_empty(message: &str, muted: Hsla, leading: Option<AnyElement>) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .px_6()
        .text_sm()
        .text_color(muted)
        .children(leading)
        .child(message.to_owned())
}

/// Boxed "no items" placeholder used inside list panels.
pub fn boxed_empty(message: &str, colors: &gpui_component::ThemeColor) -> AnyElement {
    div()
        .p_6()
        .mx_6()
        .rounded_lg()
        .border_1()
        .border_color(colors.border)
        .bg(colors.muted.opacity(0.3))
        .text_center()
        .text_sm()
        .text_color(colors.muted_foreground)
        .child(message.to_string())
        .into_any_element()
}

/// Title row for panel headers: pre-styled icon + semibold title.
/// Mount it inside the screen's own header container (which owns background,
/// borders, padding, and trailing actions) so headers share typography while
/// keeping their layout.
pub fn panel_title(icon: AnyElement, title: &str, foreground: Hsla) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(foreground)
        .child(icon)
        .child(title.to_string())
}

/// Fixed-height spacer reserving the macOS traffic-light clearance zone.
pub fn clearance_spacer() -> Div {
    div()
        .h(crate::theme::WINDOW_CONTROLS_CLEARANCE)
        .flex_none()
}
