//! Saved query create/rename modal dialog and sidebar context menu.

use gpui::{AnyElement, Context, MouseButton, Window, div, prelude::*, px};

use crate::app::Rosier;
use crate::i18n::t;
use crate::theme;
use crate::ui::{button, dialog_card, menu_surface, modal_backdrop, primary_button};
use crate::ui_menus::menu_row;

/// What the saved query name dialog is currently doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SavedQueryDialog {
    Create,
    Rename(i64),
}

impl Rosier {
    pub(crate) fn open_save_query_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saved_query_menu = None;
        self.saved_query_dialog_error = None;
        self.saved_query_dialog = Some(SavedQueryDialog::Create);
        self.saved_query_dialog_input.update(cx, |input, cx| {
            input.set_initial("");
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn open_rename_saved_query_dialog(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.lib.saved_query_by_id(id).map(|q| q.name.clone()) else {
            return;
        };
        self.saved_query_menu = None;
        self.saved_query_dialog_error = None;
        self.saved_query_dialog = Some(SavedQueryDialog::Rename(id));
        self.saved_query_dialog_input.update(cx, |input, cx| {
            input.set_initial(&current);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn close_saved_query_dialog(&mut self, cx: &mut Context<Self>) {
        self.saved_query_dialog = None;
        self.saved_query_dialog_error = None;
        self.keys_back = true;
        cx.notify();
    }

    pub(crate) fn confirm_saved_query_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.saved_query_dialog else { return };
        let text = self.saved_query_dialog_input.read(cx).text();
        let res = match dialog {
            SavedQueryDialog::Create => self.save_current_query(&text, cx).map(|_| ()),
            SavedQueryDialog::Rename(id) => self.rename_saved_query(id, &text, cx),
        };
        if let Err(key) = res {
            self.saved_query_dialog_error = Some(t(key).to_string());
            cx.notify();
            return;
        }
        self.close_saved_query_dialog(cx);
    }

    pub(crate) fn render_saved_query_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.saved_query_dialog?;
        let title = match dialog {
            SavedQueryDialog::Create => t("saved_query.create"),
            SavedQueryDialog::Rename(_) => t("saved_query.rename"),
        };
        let err = self.saved_query_dialog_error.clone();
        Some(
            modal_backdrop("saved-query-dialog-backdrop")
                .on_click(cx.listener(|this, _, _, cx| this.close_saved_query_dialog(cx)))
                .child(
                    dialog_card("saved-query-dialog")
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(div().text_lg().child(title))
                        .child(self.saved_query_dialog_input.clone())
                        .children(err.map(|e| div().text_xs().text_color(theme::danger()).child(e)))
                        .child(
                            div()
                                .pt_2()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap_2()
                                .child(
                                    button("saved-query-dialog-cancel")
                                        .child(t("remove.cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| this.close_saved_query_dialog(cx))),
                                )
                                .child(
                                    primary_button("saved-query-dialog-save", t("tags.save"))
                                        .on_click(cx.listener(|this, _, _, cx| this.confirm_saved_query_dialog(cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn render_saved_query_menu(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (id, at) = self.saved_query_menu?;
        let rename = menu_row("saved-query-menu-rename".into(), t("saved_query.rename").to_string(), false).on_click(
            cx.listener(move |this, _, window, cx| {
                this.open_rename_saved_query_dialog(id, window, cx);
            }),
        );
        let delete = menu_row("saved-query-menu-delete".into(), t("saved_query.delete").to_string(), false).on_click(
            cx.listener(move |this, _, _, cx| {
                this.delete_saved_query(id, cx);
            }),
        );
        let panel = menu_surface()
            .id("saved-query-menu")
            .occlude()
            .w(px(168.0))
            .p_1()
            .flex()
            .flex_col()
            .child(rename)
            .child(delete)
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, ev, _, cx| {
                this.menu_closed_by(ev, "saved-query-menu");
                this.saved_query_menu = None;
                this.keep_from_tiles(ev, cx);
                cx.notify();
            }));
        let placed = gpui::anchored().snap_to_window_with_margin(px(8.0)).position(at).child(panel);
        Some(gpui::deferred(placed).into_any_element())
    }
}
