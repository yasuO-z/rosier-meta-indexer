//! Tag creation/rename dialog and sidebar tag context menu.

use gpui::{AnyElement, Context, MouseButton, Window, div, prelude::*, px};

use crate::app::Rosier;
use crate::i18n::t;
use crate::theme;
use crate::ui::{button, dialog_card, menu_surface, modal_backdrop, primary_button};
use crate::ui_menus::menu_row;

/// What the tag name dialog is currently doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TagDialog {
    Create,
    Rename(i64),
}

impl Rosier {
    pub(crate) fn open_create_tag_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tag_menu = None;
        self.tag_dialog_error = None;
        self.tag_dialog = Some(TagDialog::Create);
        self.tag_dialog_input.update(cx, |input, cx| {
            input.set_initial("");
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn open_rename_tag_dialog(&mut self, tag_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.lib.tag_by_id(tag_id).map(|tag| tag.name.clone()) else {
            return;
        };
        self.tag_menu = None;
        self.tag_dialog_error = None;
        self.tag_dialog = Some(TagDialog::Rename(tag_id));
        self.tag_dialog_input.update(cx, |input, cx| {
            input.set_initial(&current);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn close_tag_dialog(&mut self, cx: &mut Context<Self>) {
        self.tag_dialog = None;
        self.tag_dialog_error = None;
        self.keys_back = true;
        cx.notify();
    }

    pub(crate) fn confirm_tag_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.tag_dialog else { return };
        let text = self.tag_dialog_input.read(cx).text();
        match dialog {
            TagDialog::Create => {
                if self.create_or_attach_tag(&text, &[], cx).is_none() {
                    self.tag_dialog_error = Some(t("tags.name-placeholder").to_string());
                    cx.notify();
                    return;
                }
            }
            TagDialog::Rename(tag_id) => {
                if let Err(key) = self.rename_tag(tag_id, &text, cx) {
                    self.tag_dialog_error = Some(t(key).to_string());
                    cx.notify();
                    return;
                }
            }
        }
        self.close_tag_dialog(cx);
    }

    pub(crate) fn render_tag_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.tag_dialog?;
        let title = match dialog {
            TagDialog::Create => t("tags.create"),
            TagDialog::Rename(_) => t("tags.rename"),
        };
        let err = self.tag_dialog_error.clone();
        Some(
            modal_backdrop("tag-dialog-backdrop")
                .on_click(cx.listener(|this, _, _, cx| this.close_tag_dialog(cx)))
                .child(
                    dialog_card("tag-dialog")
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(div().text_lg().child(title))
                        .child(self.tag_dialog_input.clone())
                        .children(err.map(|e| div().text_xs().text_color(theme::danger()).child(e)))
                        .child(
                            div()
                                .pt_2()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap_2()
                                .child(
                                    button("tag-dialog-cancel")
                                        .child(t("remove.cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| this.close_tag_dialog(cx))),
                                )
                                .child(
                                    primary_button("tag-dialog-save", t("tags.save"))
                                        .on_click(cx.listener(|this, _, _, cx| this.confirm_tag_dialog(cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn render_tag_menu(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (tag_id, at) = self.tag_menu?;
        let rename = menu_row("tag-menu-rename".into(), t("tags.rename").to_string(), false).on_click(cx.listener(
            move |this, _, window, cx| {
                this.open_rename_tag_dialog(tag_id, window, cx);
            },
        ));
        let delete = menu_row("tag-menu-delete".into(), t("tags.delete").to_string(), false).on_click(cx.listener(
            move |this, _, _, cx| {
                this.delete_tag(tag_id, cx);
            },
        ));
        let panel = menu_surface()
            .id("tag-menu")
            .occlude()
            .w(px(168.0))
            .p_1()
            .flex()
            .flex_col()
            .child(rename)
            .child(delete)
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, ev, _, cx| {
                this.menu_closed_by(ev, "tag-menu");
                this.tag_menu = None;
                this.keep_from_tiles(ev, cx);
                cx.notify();
            }));
        let placed = gpui::anchored().snap_to_window_with_margin(px(8.0)).position(at).child(panel);
        Some(gpui::deferred(placed).into_any_element())
    }
}
