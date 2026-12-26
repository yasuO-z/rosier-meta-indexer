//! Offline local model management and library usage overlay.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AnyElement, ClipboardItem, Context, Entity, RenderImage, ScrollHandle, SharedString, Window, div, prelude::*, px,
};

use crate::app::Rosier;
use crate::assets::Icon;
use crate::i18n::{human_size, t, tf, thousands};
use crate::models::{self, LibraryModelUsage, yaml::ExtraModelPath};
use crate::render_images::drop_images;
use crate::search::{SearchEvent, SearchInput};
use crate::theme;
use crate::ui::{
    DrawnAs as _, button, glass, glass_sheen, icon, modal_backdrop, primary_button, round_button, segment, segmented,
};
use crate::ui_scrollbar::Bar;

const MAX_SHOWN_MODELS: usize = 150;
const MODELS_DIALOG_MAX_W: f32 = 1290.0;
const MODELS_DIALOG_MAX_H: f32 = 1020.0;
const AUTO_EXPAND_MAX_FOLDERS: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ModelsTab {
    #[default]
    Local,
    Library,
}

#[derive(Clone, Debug)]
pub(crate) struct ModelTaskProgress {
    #[allow(dead_code, reason = "kept for future progress bar rendering")]
    pub processed: usize,
    #[allow(dead_code, reason = "kept for future progress bar rendering")]
    pub total: usize,
    pub message: String,
}

pub(crate) struct ModelsDialogState {
    pub tab: ModelsTab,
    pub auto_switched: bool,
    pub search: Entity<SearchInput>,
    pub selected_category: Option<String>,
    pub selected_base_model: Option<String>,
    pub usage: Vec<LibraryModelUsage>,
    pub loading_usage: bool,
    pub yaml_import: Option<(PathBuf, Result<Vec<ExtraModelPath>, String>)>,
    /// The entries of `yaml_import` that are checked, by index.
    pub yaml_selected: HashSet<usize>,
    /// Whether the list of the chosen model folders is open.
    pub folders_open: bool,
    pub previews: HashMap<PathBuf, Option<Arc<RenderImage>>>,
    pub scroll: ScrollHandle,
    pub library_scroll: ScrollHandle,
    pub yaml_scroll: ScrollHandle,
    pub folders_scroll: ScrollHandle,
}

impl ModelsDialogState {
    pub fn has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.search.read(cx).is_focused(window)
    }
}

impl Rosier {
    pub(crate) fn open_models_dialog(&mut self, cx: &mut Context<Self>) {
        self.close_menus();
        let back = self.focus.clone();
        let search = cx.new(|cx| SearchInput::new(t("models.search-placeholder").into(), back, cx).in_dialog());
        cx.subscribe(&search, |this, _, ev, cx| match ev {
            SearchEvent::Changed => cx.notify(),
            SearchEvent::Leave => this.close_models_dialog(cx),
            SearchEvent::Confirm | SearchEvent::Enter => {}
        })
        .detach();
        self.models_dialog = Some(ModelsDialogState {
            tab: ModelsTab::Local,
            auto_switched: false,
            search,
            selected_category: None,
            selected_base_model: None,
            usage: Vec::new(),
            loading_usage: true,
            yaml_import: None,
            yaml_selected: HashSet::new(),
            // A long list would take the dialog; it opens when it is short.
            folders_open: self.lib.model_folders.len() <= AUTO_EXPAND_MAX_FOLDERS,
            previews: HashMap::new(),
            scroll: ScrollHandle::new(),
            library_scroll: ScrollHandle::new(),
            yaml_scroll: ScrollHandle::new(),
            folders_scroll: ScrollHandle::new(),
        });
        self.refresh_library_model_usage(cx);
        self.load_model_previews(cx);
        cx.notify();
    }

    pub(crate) fn close_models_dialog(&mut self, cx: &mut Context<Self>) {
        self.models_usage_seq += 1;
        if let Some(d) = self.models_dialog.take() {
            let images: Vec<Arc<RenderImage>> = d.previews.into_values().flatten().collect();
            if !images.is_empty() {
                drop_images(images, cx);
            }
        }
        self.keys_back = true;
        cx.notify();
    }

    pub(crate) fn render_models_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (
            tab,
            search,
            selected_cat,
            selected_base,
            usage,
            loading_usage,
            yaml_import,
            yaml_selected,
            folders_open,
            previews,
            scroll,
            library_scroll,
            yaml_scroll,
            folders_scroll,
        ) = {
            let d = self.models_dialog.as_ref()?;
            (
                d.tab,
                d.search.clone(),
                d.selected_category.clone(),
                d.selected_base_model.clone(),
                d.usage.clone(),
                d.loading_usage,
                d.yaml_import.clone(),
                d.yaml_selected.clone(),
                d.folders_open,
                d.previews.clone(),
                d.scroll.clone(),
                d.library_scroll.clone(),
                d.yaml_scroll.clone(),
                d.folders_scroll.clone(),
            )
        };
        let search_text = search.read(cx).text().trim().to_ascii_lowercase();
        let local_count = self.lib.local_models.len();
        let usage_count = usage.len();
        let task = self.models_task.clone();

        let tabs = segmented().children(
            [
                (ModelsTab::Local, "models-tab-local", tf("models.tab-local", &[("n", thousands(local_count))])),
                (ModelsTab::Library, "models-tab-library", tf("models.tab-library", &[("n", thousands(usage_count))])),
            ]
            .into_iter()
            .map(|(which, id, label)| {
                segment(id, tab == which).h(px(24.0)).px_2().child(label).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(d) = &mut this.models_dialog {
                            d.tab = which;
                            d.auto_switched = true;
                            cx.notify();
                        }
                    },
                ))
            }),
        );

        let header = div()
            .flex_none()
            .px_4()
            .py_3()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(theme::line())
            .child(div().text_base().font_weight(gpui::FontWeight::SEMIBOLD).child(t("models.title")))
            .child(tabs)
            .child(div().flex_grow_1())
            .child(
                round_button("models-dialog-close", 24.0)
                    .hover(|s| s.bg(theme::raised_hover()))
                    .child(icon(Icon::Close, 14.0, theme::text_dim()))
                    .on_click(cx.listener(|this, _, _, cx| this.close_models_dialog(cx))),
            );

        let busy_bar = task.as_ref().map(|tp| {
            div()
                .flex_none()
                .px_4()
                .py_1p5()
                .bg(theme::accent_soft())
                .border_b_1()
                .border_color(theme::line())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_xs()
                .child(div().flex_1().truncate().child(tp.message.clone()))
                .child(
                    button("models-task-cancel")
                        .h(px(22.0))
                        .px_2()
                        .text_xs()
                        .child(t("remove.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_models_task(cx))),
                )
        });

        let body = match tab {
            ModelsTab::Local => self.render_models_local_tab(
                search,
                search_text,
                selected_cat,
                selected_base,
                &usage,
                yaml_import,
                &yaml_selected,
                folders_open,
                &previews,
                scroll,
                yaml_scroll,
                folders_scroll,
                task.is_some(),
                cx,
            ),
            ModelsTab::Library => {
                self.render_models_library_tab(search, search_text, usage, loading_usage, &previews, library_scroll, cx)
            }
        };

        Some(
            modal_backdrop("models-dialog-backdrop")
                .p_4()
                .on_click(cx.listener(|this, _, _, cx| this.close_models_dialog(cx)))
                .child(
                    glass(theme::R_PANEL)
                        .id("models-dialog")
                        .drawn_as(|| "models-dialog".into())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .bg(gpui::Rgba { a: 1.0, ..theme::card() })
                        .w_full()
                        .max_w(px(MODELS_DIALOG_MAX_W))
                        .h_full()
                        .max_h(px(MODELS_DIALOG_MAX_H))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(glass_sheen(theme::R_PANEL))
                        .child(header)
                        .children(busy_bar)
                        .child(body),
                )
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments, reason = "modal tab renderer taking snapshotted dialog state")]
    fn render_models_local_tab(
        &mut self,
        search: Entity<SearchInput>,
        search_text: String,
        selected_cat: Option<String>,
        selected_base: Option<String>,
        usage: &[LibraryModelUsage],
        yaml_import: Option<(PathBuf, Result<Vec<ExtraModelPath>, String>)>,
        yaml_selected: &HashSet<usize>,
        folders_open: bool,
        previews: &HashMap<PathBuf, Option<Arc<RenderImage>>>,
        scroll: ScrollHandle,
        yaml_scroll: ScrollHandle,
        folders_scroll: ScrollHandle,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let folders = self.lib.model_folders.clone();
        let has_folders = !folders.is_empty();
        let has_models = !self.lib.local_models.is_empty();

        let mut categories: Vec<String> = self.lib.local_models.iter().filter_map(|m| m.category.clone()).collect();
        categories.sort_by_key(|a| a.to_lowercase());
        categories.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

        let mut base_models: Vec<String> = self.lib.local_models.iter().filter_map(|m| m.base_model.clone()).collect();
        base_models.sort_by_key(|a| a.to_lowercase());
        base_models.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

        let toolbar = div()
            .flex_none()
            .px_4()
            .py_2()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme::line())
            .child(
                button("models-add-folder")
                    .h(px(28.0))
                    .px_2p5()
                    .text_xs()
                    .child(icon(Icon::Plus, 12.0, theme::text_dim()))
                    .child(t("models.add-folder"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.models_task.is_none() {
                            this.add_model_folder_prompt(cx);
                        }
                    })),
            )
            .child(button("models-import-yaml").h(px(28.0)).px_2p5().text_xs().child(t("models.import-yaml")).on_click(
                cx.listener(|this, _, _, cx| {
                    if this.models_task.is_none() {
                        this.import_yaml_prompt(cx);
                    }
                }),
            ))
            .child(button("models-scan").h(px(28.0)).px_2p5().text_xs().child(t("models.scan")).on_click(cx.listener(
                move |this, _, _, cx| {
                    if !busy && has_folders {
                        this.scan_model_folders(false, cx);
                    }
                },
            )))
            .child(
                button("models-compute-sha256")
                    .h(px(28.0))
                    .px_2p5()
                    .text_xs()
                    .child(t("models.compute-sha256"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !busy && has_models {
                            this.compute_all_models_sha256(cx);
                        }
                    })),
            )
            .child(if self.settings.civitai_sync {
                button("models-sync-civitai")
                    .h(px(28.0))
                    .px_2p5()
                    .text_xs()
                    .child(t("models.sync-civitai"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !busy && has_models {
                            this.sync_all_models_civitai(false, cx);
                        }
                    }))
                    .into_any_element()
            } else {
                button("models-civitai-optin")
                    .h(px(28.0))
                    .px_2p5()
                    .text_xs()
                    .child(t("models.civitai-enable-hint"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_models_dialog(cx);
                        this.open_settings(cx);
                        this.show_settings_page(crate::ui_settings::Page::Privacy, cx);
                    }))
                    .into_any_element()
            })
            .child(div().flex_1().min_w(px(180.0)).child(search));

        let existing_folder_keys: HashSet<String> = folders
            .iter()
            .map(|f| {
                let s = f.path.to_string_lossy();
                if cfg!(windows) { s.to_ascii_lowercase() } else { s.into_owned() }
            })
            .collect();

        let yaml_panel = yaml_import.map(|(yaml_path, parsed)| {
            div()
                .flex_none()
                .px_4()
                .py_2p5()
                .bg(theme::raised())
                .border_b_1()
                .border_color(theme::line())
                .flex()
                .flex_col()
                .gap_2()
                .child(match parsed {
                    Ok(entries) => {
                        let exist_count = entries.iter().filter(|e| e.exists).count();
                        let selected_count =
                            entries.iter().enumerate().filter(|(i, e)| e.exists && yaml_selected.contains(i)).count();
                        let has_selected = selected_count > 0;
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(180.0))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .truncate()
                                                    .child(tf("models.yaml-title", &[("n", exist_count.to_string())])),
                                            )
                                            .child(div().text_xs().text_color(theme::text_faint()).child(tf(
                                                "models.yaml-selected",
                                                &[
                                                    ("selected", selected_count.to_string()),
                                                    ("total", exist_count.to_string()),
                                                ],
                                            ))),
                                    )
                                    .child(
                                        button("models-yaml-core")
                                            .h(px(24.0))
                                            .px_2()
                                            .text_xs()
                                            .child(t("models.yaml-select-core"))
                                            .on_click(cx.listener(|this, _, _, cx| this.select_core_yaml_entries(cx))),
                                    )
                                    .child(
                                        button("models-yaml-all")
                                            .h(px(24.0))
                                            .px_2()
                                            .text_xs()
                                            .child(t("models.yaml-select-all"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.select_all_yaml_entries(true, cx);
                                            })),
                                    )
                                    .child(
                                        button("models-yaml-none")
                                            .h(px(24.0))
                                            .px_2()
                                            .text_xs()
                                            .child(t("models.yaml-select-none"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.select_all_yaml_entries(false, cx);
                                            })),
                                    )
                                    .child(
                                        button("models-yaml-cancel")
                                            .h(px(24.0))
                                            .px_2()
                                            .text_xs()
                                            .child(t("remove.cancel"))
                                            .on_click(cx.listener(|this, _, _, cx| this.cancel_yaml_import(cx))),
                                    )
                                    .child(
                                        primary_button("models-yaml-confirm", t("models.yaml-import-confirm"))
                                            .h(px(26.0))
                                            .px_3()
                                            .text_xs()
                                            .when(!has_selected, |d| d.opacity(0.45))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if has_selected {
                                                    this.confirm_yaml_import(cx);
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .relative()
                                    .child(
                                        div()
                                            .id("models-yaml-list")
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .max_h(px(240.0))
                                            .overflow_y_scroll()
                                            .track_scroll(&yaml_scroll)
                                            .pr(px(12.0))
                                            .children(entries.into_iter().enumerate().map(|(i, e)| {
                                                let checked = e.exists && yaml_selected.contains(&i);
                                                let path_text = e.path.to_string_lossy().into_owned();
                                                let key = if cfg!(windows) {
                                                    path_text.to_ascii_lowercase()
                                                } else {
                                                    path_text.clone()
                                                };
                                                let already_added = existing_folder_keys.contains(&key);
                                                let checkbox = div()
                                                    .flex_none()
                                                    .size(px(15.0))
                                                    .rounded(px(3.0))
                                                    .border_1()
                                                    .border_color(if !e.exists {
                                                        theme::line()
                                                    } else if checked {
                                                        theme::accent()
                                                    } else {
                                                        theme::glass_edge()
                                                    })
                                                    .when(checked, |d| d.bg(theme::accent()))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .when(checked, |d| d.child(icon(Icon::Check, 11.0, gpui::white())));
                                                div()
                                                    .id(("models-yaml-row", i))
                                                    .px_1p5()
                                                    .py_1()
                                                    .rounded(px(theme::R_SMALL))
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap_2()
                                                    .text_xs()
                                                    .text_color(if e.exists {
                                                        theme::text()
                                                    } else {
                                                        theme::text_faint()
                                                    })
                                                    .when(e.exists, |d| {
                                                        d.cursor_pointer()
                                                            .hover(|s| s.bg(theme::raised_hover()))
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                this.toggle_yaml_entry(i, cx);
                                                            }))
                                                    })
                                                    .child(checkbox)
                                                    .child(
                                                        div()
                                                            .flex_none()
                                                            .px_1p5()
                                                            .py_0p5()
                                                            .rounded(px(theme::R_BADGE))
                                                            .bg(theme::raised_active())
                                                            .child(e.category),
                                                    )
                                                    .child(div().flex_1().min_w_0().truncate().child(path_text))
                                                    .when(already_added, |d| {
                                                        d.child(
                                                            div()
                                                                .flex_none()
                                                                .px_1p5()
                                                                .py_0p5()
                                                                .rounded(px(theme::R_BADGE))
                                                                .bg(theme::accent_soft())
                                                                .text_color(theme::text_dim())
                                                                .child(t("models.yaml-added")),
                                                        )
                                                    })
                                                    .when(!e.exists, |d| {
                                                        d.child(
                                                            div()
                                                                .flex_none()
                                                                .text_color(theme::danger())
                                                                .child(t("models.yaml-missing")),
                                                        )
                                                    })
                                            })),
                                    )
                                    .child(
                                        self.scroll_scrollbar(Bar::ModelsYaml, &yaml_scroll, cx)
                                            .top(px(2.0))
                                            .bottom(px(2.0))
                                            .right(px(1.0)),
                                    ),
                            )
                            .into_any_element()
                    }
                    Err(err) => div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(theme::danger())
                        .child(div().flex_1().truncate().child(format!("{}: {err}", yaml_path.display())))
                        .child(
                            button("models-yaml-cancel")
                                .h(px(24.0))
                                .px_2()
                                .child(t("remove.cancel"))
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_yaml_import(cx))),
                        )
                        .into_any_element(),
                })
        });

        let folder_turn = gpui::Transformation::rotate(gpui::percentage(if folders_open { 0.25 } else { 0.0 }));
        let chips_bar = has_folders.then(|| {
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(theme::line())
                .child(
                    div()
                        .px_4()
                        .py_1p5()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .child(
                            button("models-folders-toggle")
                                .h(px(24.0))
                                .px_2()
                                .gap_1()
                                .text_xs()
                                .when(folders_open, |d| d.bg(theme::raised_active()).text_color(theme::text()))
                                .child(icon(Icon::Chevron, 12.0, theme::text_dim()).with_transformation(folder_turn))
                                .child(tf("models.folders-count", &[("n", thousands(folders.len()))]))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_model_folders_open(cx))),
                        )
                        .when(!categories.is_empty(), |d| {
                            d.child(div().w(px(1.0)).h(px(14.0)).bg(theme::line()))
                                .child(div().text_color(theme::text_faint()).child(t("models.category")))
                                .child(
                                    div()
                                        .id("models-cat-all")
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(theme::R_BADGE))
                                        .cursor_pointer()
                                        .bg(if selected_cat.is_none() {
                                            theme::raised_active()
                                        } else {
                                            theme::raised()
                                        })
                                        .child(t("models.all"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(d) = &mut this.models_dialog {
                                                d.selected_category = None;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .children(categories.iter().enumerate().map(|(k, cat)| {
                                    let active = selected_cat.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(cat));
                                    let pick = cat.clone();
                                    div()
                                        .id(("models-cat", k))
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(theme::R_BADGE))
                                        .cursor_pointer()
                                        .bg(if active { theme::raised_active() } else { theme::raised() })
                                        .child(cat.clone())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(d) = &mut this.models_dialog {
                                                d.selected_category = Some(pick.clone());
                                                cx.notify();
                                            }
                                        }))
                                }))
                        })
                        .when(!base_models.is_empty(), |d| {
                            d.child(div().w(px(1.0)).h(px(14.0)).bg(theme::line()))
                                .child(div().text_color(theme::text_faint()).child(t("models.base-model")))
                                .child(
                                    div()
                                        .id("models-base-all")
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(theme::R_BADGE))
                                        .cursor_pointer()
                                        .bg(if selected_base.is_none() {
                                            theme::raised_active()
                                        } else {
                                            theme::raised()
                                        })
                                        .child(t("models.all"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(d) = &mut this.models_dialog {
                                                d.selected_base_model = None;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .children(base_models.iter().enumerate().map(|(k, bm)| {
                                    let active = selected_base.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(bm));
                                    let pick = bm.clone();
                                    div()
                                        .id(("models-base", k))
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(theme::R_BADGE))
                                        .cursor_pointer()
                                        .bg(if active { theme::raised_active() } else { theme::raised() })
                                        .child(bm.clone())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(d) = &mut this.models_dialog {
                                                d.selected_base_model = Some(pick.clone());
                                                cx.notify();
                                            }
                                        }))
                                }))
                        }),
                )
                .when(folders_open, |d| {
                    d.child(
                        div()
                            .relative()
                            .border_t_1()
                            .border_color(theme::line())
                            .bg(theme::raised())
                            .child(
                                div()
                                    .id("models-folders-list")
                                    .drawn_as(|| "models-folders-list".into())
                                    .px_4()
                                    .py_1p5()
                                    .max_h(px(140.0))
                                    .overflow_y_scroll()
                                    .track_scroll(&folders_scroll)
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .children(folders.iter().enumerate().map(|(k, f)| {
                                        let fid = f.id;
                                        let label = match &f.category {
                                            Some(c) => format!("[{c}] {}", f.path.display()),
                                            None => f.path.to_string_lossy().into_owned(),
                                        };
                                        div()
                                            .id(("models-folder-rm", k))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_1()
                                            .px_2()
                                            .py_0p5()
                                            .rounded(px(theme::R_BADGE))
                                            .bg(theme::card())
                                            .hover(|s| s.bg(theme::raised_hover()))
                                            .cursor_pointer()
                                            .child(div().max_w(px(360.0)).truncate().child(label))
                                            .child(icon(Icon::Close, 10.0, theme::text_faint()))
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| this.remove_model_folder(fid, cx)),
                                            )
                                    })),
                            )
                            .child(
                                self.scroll_scrollbar(Bar::ModelsFolders, &folders_scroll, cx)
                                    .top(px(4.0))
                                    .bottom(px(4.0))
                                    .right(px(2.0)),
                            ),
                    )
                })
        });

        let filtered: Vec<_> = self
            .lib
            .local_models
            .iter()
            .filter(|m| {
                selected_cat
                    .as_deref()
                    .is_none_or(|c| m.category.as_deref().is_some_and(|mc| mc.eq_ignore_ascii_case(c)))
            })
            .filter(|m| {
                selected_base
                    .as_deref()
                    .is_none_or(|b| m.base_model.as_deref().is_some_and(|mb| mb.eq_ignore_ascii_case(b)))
            })
            .filter(|m| {
                if search_text.is_empty() {
                    return true;
                }
                m.filename.to_ascii_lowercase().contains(&search_text)
                    || m.path.to_string_lossy().to_ascii_lowercase().contains(&search_text)
                    || m.category.as_deref().is_some_and(|c| c.to_ascii_lowercase().contains(&search_text))
                    || m.base_model.as_deref().is_some_and(|b| b.to_ascii_lowercase().contains(&search_text))
                    || m.autov2.as_deref().is_some_and(|h| h.contains(&search_text))
                    || m.legacy_hash.as_deref().is_some_and(|h| h.contains(&search_text))
                    || m.sha256.as_deref().is_some_and(|h| h.contains(&search_text))
                    || m.tags.iter().any(|t| t.to_ascii_lowercase().contains(&search_text))
            })
            .cloned()
            .collect();
        let total = filtered.len();
        let shown = total.min(MAX_SHOWN_MODELS);

        let list = if !has_folders {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_sm()
                .text_color(theme::text_faint())
                .child(t("models.no-folders"))
                .into_any_element()
        } else if filtered.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme::text_faint())
                .child(t("models.empty"))
                .into_any_element()
        } else {
            let list_scroll = div()
                .id("models-local-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .p_3()
                .pr(px(14.0))
                .flex()
                .flex_col()
                .gap_2()
                .children(filtered.into_iter().take(MAX_SHOWN_MODELS).enumerate().map(|(idx, m)| {
                    let mid = m.id;
                    let used = models::usage_count_for(&m, usage);
                    let civitai = self.lib.civitai_for_model(&m).cloned();
                    let civitai_matched = civitai.as_ref().is_some_and(models::civitai::CivitaiInfo::is_matched);
                    let display_title = civitai
                        .as_ref()
                        .filter(|c| c.is_matched())
                        .and_then(|c| c.model_name.clone())
                        .unwrap_or_else(|| m.filename.clone());
                    let display_base = civitai
                        .as_ref()
                        .filter(|c| c.is_matched())
                        .and_then(|c| c.base_model.clone())
                        .or_else(|| m.base_model.clone());
                    let display_triggers = civitai
                        .as_ref()
                        .filter(|c| c.is_matched() && !c.trained_words.is_empty())
                        .map_or_else(|| m.tags.clone(), |c| c.trained_words.clone());
                    let page_url = civitai.as_ref().and_then(models::civitai::CivitaiInfo::page_url);
                    let is_red = civitai_matched
                        && civitai.as_ref().is_some_and(|c| c.source_host == models::civitai::FALLBACK_HOST);
                    let is_not_found = civitai.as_ref().is_some_and(|c| c.not_found);
                    let preview = self.model_preview_source(&m).and_then(|src| {
                        let im = previews.get(&src.path).and_then(Clone::clone)?;
                        Some((im, src.is_video))
                    });
                    let hash_line = match (&m.autov2, &m.legacy_hash) {
                        (Some(a), Some(l)) => format!("AutoV2: {a} · Legacy: {l}"),
                        (Some(a), None) => format!("AutoV2: {a}"),
                        (None, Some(l)) => format!("Legacy: {l}"),
                        (None, None) => String::new(),
                    };
                    let copy_hash = m.autov2.clone();
                    let civitai_enabled = self.settings.civitai_sync;
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_3()
                        .p_2p5()
                        .rounded(px(theme::RADIUS))
                        .bg(theme::raised())
                        .children(preview.map(|(im, is_video)| {
                            render_model_thumb(im, 72.0, is_video, Some(format!("models-video-badge-{idx}")))
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme::text())
                                                .child(display_title),
                                        )
                                        .children(m.category.as_ref().map(|c| {
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(px(theme::R_BADGE))
                                                .bg(theme::raised_active())
                                                .text_xs()
                                                .child(c.clone())
                                        }))
                                        .children(display_base.map(|b| {
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(px(theme::R_BADGE))
                                                .bg(theme::accent_soft())
                                                .text_xs()
                                                .text_color(theme::text())
                                                .child(b)
                                        }))
                                        .when(is_red, |d| {
                                            d.child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(px(theme::R_BADGE))
                                                    .bg(theme::raised_active())
                                                    .text_xs()
                                                    .text_color(theme::danger())
                                                    .child("civitai.red"),
                                            )
                                        })
                                        .when(is_not_found, |d| {
                                            d.child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(px(theme::R_BADGE))
                                                    .bg(theme::raised_active())
                                                    .text_xs()
                                                    .text_color(theme::text_faint())
                                                    .child(t("models.not-on-civitai")),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::text_faint())
                                                .child(human_size(m.file_size)),
                                        )
                                        .when(used > 0, |d| {
                                            d.child(
                                                div()
                                                    .id(("models-used-badge", idx))
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(px(theme::R_BADGE))
                                                    .bg(theme::raised_active())
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .text_color(theme::accent())
                                                    .child(tf("models.media-count", &[("n", thousands(used))]))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.apply_local_model_to_gallery(mid, cx);
                                                    })),
                                            )
                                        }),
                                )
                                .child(div().text_xs().text_color(theme::text_faint()).truncate().child(
                                    if hash_line.is_empty() {
                                        m.path.to_string_lossy().into_owned()
                                    } else {
                                        format!("{} · {hash_line}", m.path.display())
                                    },
                                ))
                                .when(!display_triggers.is_empty(), |d| {
                                    d.child(div().flex().flex_row().flex_wrap().gap_1().children(
                                        display_triggers.iter().take(8).enumerate().map(|(ti, tag)| {
                                            let cp = tag.clone();
                                            div()
                                                .id(SharedString::from(format!("models-tag-{idx}-{ti}")))
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(px(theme::R_BADGE))
                                                .bg(theme::raised_active())
                                                .hover(|s| s.bg(theme::raised_hover()))
                                                .cursor_pointer()
                                                .text_size(px(11.0))
                                                .child(tag.clone())
                                                .on_click(cx.listener(move |_, _, _, cx| {
                                                    cx.write_to_clipboard(ClipboardItem::new_string(cp.clone()));
                                                }))
                                        }),
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(match copy_hash {
                                    Some(h) => button(SharedString::from(format!("models-copy-{idx}")))
                                        .h(px(24.0))
                                        .px_2()
                                        .text_xs()
                                        .child(t("models.copy-hash"))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(h.clone()));
                                        }))
                                        .into_any_element(),
                                    None => button(SharedString::from(format!("models-hash-{idx}")))
                                        .h(px(24.0))
                                        .px_2()
                                        .text_xs()
                                        .child(t("models.sha256"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !busy {
                                                this.compute_single_model_sha256(mid, cx);
                                            }
                                        }))
                                        .into_any_element(),
                                })
                                .when(civitai_enabled, |d| {
                                    d.child(
                                        button(SharedString::from(format!("models-civitai-{idx}")))
                                            .h(px(24.0))
                                            .px_2()
                                            .text_xs()
                                            .child(t("models.civitai-lookup"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !busy {
                                                    this.lookup_single_model_civitai(mid, true, cx);
                                                }
                                            })),
                                    )
                                })
                                .children(page_url.map(|url| {
                                    button(SharedString::from(format!("models-open-civitai-{idx}")))
                                        .h(px(24.0))
                                        .px_2()
                                        .text_xs()
                                        .child(t("models.open-civitai"))
                                        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
                                }))
                                .child(
                                    button(SharedString::from(format!("models-show-{idx}")))
                                        .h(px(24.0))
                                        .px_2()
                                        .text_xs()
                                        .child(t("models.show-gallery"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.apply_local_model_to_gallery(mid, cx);
                                        })),
                                ),
                        )
                }))
                .when(total > MAX_SHOWN_MODELS, |d| {
                    d.child(
                        div()
                            .pt_1()
                            .text_xs()
                            .text_color(theme::text_faint())
                            .text_center()
                            .child(tf("models.more", &[("shown", thousands(shown)), ("total", thousands(total))])),
                    )
                });
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(list_scroll)
                .child(self.scroll_scrollbar(Bar::Models, &scroll, cx).top(px(4.0)).bottom(px(4.0)).right(px(2.0)))
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .children(yaml_panel)
            .children(chips_bar)
            .child(list)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments, reason = "modal tab renderer taking snapshotted dialog state")]
    fn render_models_library_tab(
        &mut self,
        search: Entity<SearchInput>,
        search_text: String,
        usage: Vec<LibraryModelUsage>,
        loading_usage: bool,
        previews: &HashMap<PathBuf, Option<Arc<RenderImage>>>,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let filtered: Vec<LibraryModelUsage> = usage
            .into_iter()
            .filter(|u| {
                if search_text.is_empty() {
                    return true;
                }
                u.name.as_deref().is_some_and(|n| n.to_ascii_lowercase().contains(&search_text))
                    || u.hash.as_deref().is_some_and(|h| h.to_ascii_lowercase().contains(&search_text))
                    || u.source.to_ascii_lowercase().contains(&search_text)
            })
            .collect();
        let total = filtered.len();
        let shown = total.min(MAX_SHOWN_MODELS);

        let toolbar = div()
            .flex_none()
            .px_4()
            .py_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme::line())
            .child(div().flex_1().child(search));

        let list = if loading_usage {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme::text_faint())
                .child(t("prompts.loading"))
                .into_any_element()
        } else if filtered.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme::text_faint())
                .child(t("models.no-usage"))
                .into_any_element()
        } else {
            let list_scroll = div()
                .id("models-library-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .p_3()
                .pr(px(14.0))
                .flex()
                .flex_col()
                .gap_1p5()
                .children(filtered.into_iter().take(MAX_SHOWN_MODELS).enumerate().map(|(idx, u)| {
                    let local_match = models::match_local_for_usage(&u, &self.lib.local_models).cloned();
                    let civitai = local_match
                        .as_ref()
                        .and_then(|lm| self.lib.civitai_for_model(lm))
                        .or_else(|| u.hash.as_deref().and_then(|h| self.lib.civitai_for_hash(h)))
                        .cloned();
                    let civitai_matched = civitai.as_ref().is_some_and(models::civitai::CivitaiInfo::is_matched);
                    let page_url = civitai.as_ref().and_then(models::civitai::CivitaiInfo::page_url);
                    let civitai_enabled = self.settings.civitai_sync;
                    let lookup_hash = u.hash.clone();
                    let busy = self.models_task.is_some();
                    let title = u
                        .name
                        .clone()
                        .or_else(|| civitai.as_ref().filter(|c| c.is_matched()).and_then(|c| c.model_name.clone()))
                        .or_else(|| local_match.as_ref().map(|m| m.filename.clone()))
                        .or_else(|| u.hash.clone())
                        .unwrap_or_default();
                    let preview = self.usage_preview_source(&u, local_match.as_ref()).and_then(|src| {
                        let im = previews.get(&src.path).and_then(Clone::clone)?;
                        Some((im, src.is_video))
                    });
                    let apply_u = u.clone();
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .rounded(px(theme::RADIUS))
                        .bg(theme::raised())
                        .children(preview.map(|(im, is_video)| render_model_thumb(im, 48.0, is_video, None)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme::text())
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(px(theme::R_BADGE))
                                                .bg(theme::raised_active())
                                                .text_xs()
                                                .child(tf("models.media-count", &[("n", thousands(u.image_count))])),
                                        )
                                        .child(div().text_xs().text_color(theme::text_faint()).child(u.source.clone()))
                                        .when(local_match.is_some(), |d| {
                                            d.child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(px(theme::R_BADGE))
                                                    .bg(theme::accent_soft())
                                                    .text_xs()
                                                    .child(t("models.local-match")),
                                            )
                                        })
                                        .when(civitai_matched, |d| {
                                            d.children(civitai.as_ref().and_then(|c| c.base_model.clone()).map(|b| {
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded(px(theme::R_BADGE))
                                                    .bg(theme::raised_active())
                                                    .text_xs()
                                                    .child(b)
                                            }))
                                        }),
                                )
                                .when(u.hash.is_some() || local_match.is_some(), |d| {
                                    let mut parts = Vec::new();
                                    if let Some(h) = &u.hash {
                                        parts.push(h.clone());
                                    }
                                    if let Some(lm) = &local_match {
                                        parts.push(lm.path.to_string_lossy().into_owned());
                                    }
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text_faint())
                                            .truncate()
                                            .child(parts.join(" · ")),
                                    )
                                }),
                        )
                        .when(civitai_enabled && lookup_hash.is_some(), |d| {
                            let h = lookup_hash.clone().unwrap_or_default();
                            d.child(
                                button(SharedString::from(format!("models-lib-civitai-{idx}")))
                                    .h(px(24.0))
                                    .px_2()
                                    .text_xs()
                                    .flex_none()
                                    .child(t("models.civitai-lookup"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !busy {
                                            this.lookup_hash_civitai(h.clone(), true, cx);
                                        }
                                    })),
                            )
                        })
                        .children(page_url.map(|url| {
                            button(SharedString::from(format!("models-lib-open-civitai-{idx}")))
                                .h(px(24.0))
                                .px_2()
                                .text_xs()
                                .flex_none()
                                .child(t("models.open-civitai"))
                                .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
                        }))
                        .child(
                            button(SharedString::from(format!("models-lib-show-{idx}")))
                                .h(px(24.0))
                                .px_2()
                                .text_xs()
                                .flex_none()
                                .child(t("models.show-gallery"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply_usage_to_gallery(apply_u.clone(), cx);
                                })),
                        )
                }))
                .when(total > MAX_SHOWN_MODELS, |d| {
                    d.child(
                        div()
                            .pt_1()
                            .text_xs()
                            .text_color(theme::text_faint())
                            .text_center()
                            .child(tf("models.more", &[("shown", thousands(shown)), ("total", thousands(total))])),
                    )
                });
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(list_scroll)
                .child(self.scroll_scrollbar(Bar::Models, &scroll, cx).top(px(4.0)).bottom(px(4.0)).right(px(2.0)))
                .into_any_element()
        };

        div().flex_1().min_h_0().flex().flex_col().child(toolbar).child(list).into_any_element()
    }
}

/// Renders a square model preview thumbnail with an optional `▶` badge when it
/// was extracted from a Civitai video preview.
fn render_model_thumb(im: Arc<RenderImage>, size: f32, is_video: bool, badge_name: Option<String>) -> AnyElement {
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .rounded(px(theme::R_BADGE))
        .overflow_hidden()
        .child(gpui::img(im).size_full().object_fit(gpui::ObjectFit::Cover))
        .when(is_video, |d| {
            let badge = div()
                .absolute()
                .right(px(3.0))
                .bottom(px(3.0))
                .px_1()
                .py(px(1.5))
                .rounded(px(3.0))
                .bg(gpui::rgba(0x000000c0))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Icon::Play, 9.0, gpui::white()));
            let badge = match badge_name {
                Some(name) => badge.drawn_as(move || name),
                None => badge,
            };
            d.child(badge)
        })
        .into_any_element()
}
