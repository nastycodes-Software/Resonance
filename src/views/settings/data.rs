use gpui::prelude::*;
use gpui::{Context, IntoElement, div, px, rgb};

use crate::{
    app_state::AppState,
    components::{button, card, divider, icon},
    services::local_data,
    theme::{colors, spacing},
};

pub fn render(state: &AppState, cx: &mut Context<AppState>) -> impl IntoElement {
    let selection = state.local_data_selection;
    let location = local_data::chats_directory()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|error| error);

    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            card::surface()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_base()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(colors::TEXT))
                                .child("Local data on this device"),
                        )
                        .child(div().text_sm().text_color(rgb(colors::MUTED)).child(
                            "Resonance stores encrypted messages and cached files on this PC. \
                                 Deleting a category cannot be undone and does not delete your \
                                 account or data on other devices.",
                        )),
                )
                .child(divider::horizontal())
                .child(category_row(
                    "data-select-all",
                    selection.is_all(),
                    "Select all local data",
                    "Select every category below, including app files added by future versions.",
                    cx,
                    AppState::toggle_all_local_data,
                ))
                .child(divider::horizontal())
                .child(category_row(
                    "data-chat-history",
                    selection.chat_history,
                    "Chat history",
                    "Messages, conversations, contacts, and this device's enrollment keys. \
                     Deleting the keys may require approval from another trusted device next time you sign in.",
                    cx,
                    AppState::toggle_local_chat_history,
                ))
                .child(category_row(
                    "data-attachments",
                    selection.attachments,
                    "Cached attachments",
                    "Encrypted copies of files, images, and voice notes stored for this device.",
                    cx,
                    AppState::toggle_local_attachments,
                ))
                .child(category_row(
                    "data-credentials",
                    selection.credentials,
                    "Saved sign-in password",
                    "The password Windows Credential Manager uses to fill in your login.",
                    cx,
                    AppState::toggle_local_credentials,
                ))
                .child(divider::horizontal())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(colors::SUBTLE))
                                .child(format!("Data location: {location}")),
                        )
                        .child(div().text_xs().text_color(rgb(colors::SUBTLE)).child(
                            "Files you saved or downloaded outside the app are not part of \
                                 this data and must be removed separately.",
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(colors::TEXT))
                                .child("Permanently delete selected data"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(colors::MUTED))
                                .child(format!("Selected: {}", selection.summary())),
                        ),
                )
                .child(
                    button::destructive("Delete selected data")
                        .id("delete-local-data")
                        .tab_index(0)
                        .on_click(
                            cx.listener(|state, _, _, cx| state.request_delete_local_data(cx)),
                        ),
                ),
        )
}

fn category_row(
    id: &'static str,
    checked: bool,
    title: &'static str,
    description: &'static str,
    cx: &mut Context<AppState>,
    toggle: fn(&mut AppState, &mut Context<AppState>),
) -> impl IntoElement {
    div()
        .id(id)
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .items_start()
        .gap_3()
        .p_2()
        .rounded(px(spacing::RADIUS_MD))
        .hover(|style| style.bg(rgb(colors::PANEL_HOVER)))
        .focus_visible(|style| style.border_1().border_color(rgb(colors::FOCUS)))
        .child(div().pt(px(1.0)).child(icon::checkbox(checked)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().text_color(rgb(colors::TEXT)).child(title))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(colors::MUTED))
                        .child(description),
                ),
        )
        .on_click(cx.listener(move |state, _, _, cx| toggle(state, cx)))
        .on_key_down(
            cx.listener(move |state, event: &gpui::KeyDownEvent, _, cx| {
                let key = event.keystroke.key.as_str();
                if key.eq_ignore_ascii_case("enter") || key == "space" {
                    cx.stop_propagation();
                    toggle(state, cx);
                }
            }),
        )
}
