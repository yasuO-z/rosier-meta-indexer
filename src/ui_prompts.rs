//! Prompt aggregation and Levenshtein similarity overlay.

use gpui::{AnyElement, ClipboardItem, Context, Entity, ScrollHandle, SharedString, Window, div, prelude::*, px};

use crate::app::{Rosier, Screen};
use crate::assets::Icon;
use crate::db;
use crate::i18n::{t, tf, thousands};
use crate::prompts::{MAX_DISTANCE, PromptSource, PromptSummary, aggregate};
use crate::query::{NodeCmp, NodeOp, NodeRule, Query, SearchFilter};
use crate::search::{SearchEvent, SearchInput};
use crate::theme;
use crate::ui::{button, glass, glass_sheen, icon, modal_backdrop, round_button, segment, segmented};

/// Cap rendered rows so huge corpora stay smooth in the modal list.
const MAX_SHOWN_ROWS: usize = 200;

/// Step size for the similarity distance controls.
const DISTANCE_STEP: usize = 5;

pub(crate) struct PromptsDialogState {
    pub source: PromptSource,
    pub search: Entity<SearchInput>,
    pub full_text: bool,
    pub distance: usize,
    pub loading: bool,
    pub corpus: Vec<(i64, String)>,
    pub last_search_text: String,
    pub summary: PromptSummary,
    pub scroll: ScrollHandle,
}

impl PromptsDialogState {
    pub fn has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.search.read(cx).is_focused(window)
    }
}

impl Rosier {
    pub(crate) fn open_prompts_dialog(&mut self, cx: &mut Context<Self>) {
        self.close_menus();
        let back = self.focus.clone();
        let search = cx.new(|cx| SearchInput::new(t("prompts.search-placeholder").into(), back, cx).in_dialog());
        cx.subscribe(&search, |this, _, ev, cx| match ev {
            SearchEvent::Changed => this.recompute_prompts_summary(cx),
            SearchEvent::Leave => this.close_prompts_dialog(cx),
            SearchEvent::Confirm | SearchEvent::Enter => {}
        })
        .detach();
        self.prompts_dialog = Some(PromptsDialogState {
            source: PromptSource::Positive,
            search,
            full_text: false,
            distance: 0,
            loading: true,
            corpus: Vec::new(),
            last_search_text: String::new(),
            summary: PromptSummary::default(),
            scroll: ScrollHandle::new(),
        });
        self.load_prompts_corpus(PromptSource::Positive, true, cx);
        cx.notify();
    }

    pub(crate) fn close_prompts_dialog(&mut self, cx: &mut Context<Self>) {
        self.prompts_query_seq += 1;
        self.prompts_dialog = None;
        self.keys_back = true;
        cx.notify();
    }

    pub(crate) fn set_prompts_source(&mut self, source: PromptSource, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.prompts_dialog {
            if d.source == source && !d.loading {
                return;
            }
            d.source = source;
            d.loading = true;
        } else {
            return;
        }
        self.load_prompts_corpus(source, false, cx);
        cx.notify();
    }

    pub(crate) fn set_prompts_full_text(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.prompts_dialog {
            d.full_text = on;
        }
        self.recompute_prompts_summary(cx);
    }

    pub(crate) fn set_prompts_distance(&mut self, dist: usize, cx: &mut Context<Self>) {
        let clamped = dist.min(MAX_DISTANCE);
        if let Some(d) = &mut self.prompts_dialog {
            d.distance = clamped;
        }
        self.recompute_prompts_summary(cx);
    }

    pub(crate) fn recompute_prompts_summary(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.prompts_dialog else { return };
        let q = d.search.read(cx).text();
        d.summary = aggregate(&d.corpus, &q, d.full_text, d.distance);
        d.last_search_text = q;
        cx.notify();
    }

    /// Loads `(item_id, text)` rows from SQLite for `source`. When `auto_fallback`
    /// is true and `Positive` is empty, automatically falls back to `ComfyNode`
    /// if ComfyUI node text exists.
    pub(crate) fn load_prompts_corpus(&mut self, source: PromptSource, auto_fallback: bool, cx: &mut Context<Self>) {
        self.prompts_query_seq += 1;
        let seq = self.prompts_query_seq;
        let db_path = self.db_path.clone();
        let hide_nsfw = self.settings.hide_nsfw;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let conn = db::open(&db_path)?;
                    let rows = db::prompt_corpus(&conn, source, hide_nsfw)?;
                    if auto_fallback && source == PromptSource::Positive && rows.is_empty() {
                        let comfy = db::prompt_corpus(&conn, PromptSource::ComfyNode, hide_nsfw)?;
                        if !comfy.is_empty() {
                            return Ok::<_, anyhow::Error>((PromptSource::ComfyNode, comfy));
                        }
                    }
                    Ok((source, rows))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.prompts_query_seq != seq {
                    return;
                }
                let Some(d) = &mut this.prompts_dialog else { return };
                match res {
                    Ok((resolved_source, rows)) => {
                        d.source = resolved_source;
                        d.corpus = rows.into_iter().filter(|(id, _)| !this.lib.item_is_excluded(*id)).collect();
                    }
                    Err(e) => {
                        log::warn!("prompt corpus query failed: {e:#}");
                        d.corpus.clear();
                    }
                }
                d.loading = false;
                this.recompute_prompts_summary(cx);
            });
        })
        .detach();
    }

    /// Closes the prompts dialog and filters the browse gallery to `text`.
    pub(crate) fn apply_prompt_to_gallery(&mut self, text: String, source: PromptSource, cx: &mut Context<Self>) {
        self.prompts_query_seq += 1;
        self.prompts_dialog = None;
        self.keys_back = true;
        self.search.update(cx, |s, cx| {
            s.set_initial("");
            cx.notify();
        });
        self.query = Query::default();
        let filter = match source {
            PromptSource::Positive => SearchFilter { prompt: text, ..Default::default() },
            PromptSource::Negative => SearchFilter { negative: text, ..Default::default() },
            PromptSource::ComfyNode => SearchFilter {
                node_rules: vec![NodeRule {
                    active: true,
                    op: NodeOp::And,
                    node: String::new(),
                    property: String::new(),
                    cmp: NodeCmp::Equals,
                    value: text,
                }],
                ..Default::default()
            },
        };
        self.screen = Screen::Browse;
        self.apply_filter(filter, cx);
    }

    pub(crate) fn render_prompts_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (source, search, full_text, distance, loading, summary, scroll) = {
            let d = self.prompts_dialog.as_ref()?;
            (d.source, d.search.clone(), d.full_text, d.distance, d.loading, d.summary.clone(), d.scroll.clone())
        };

        let tabs = segmented().children(
            [
                (PromptSource::Positive, "prompts-tab-pos", t("prompts.tab-positive")),
                (PromptSource::Negative, "prompts-tab-neg", t("prompts.tab-negative")),
                (PromptSource::ComfyNode, "prompts-tab-comfy", t("prompts.tab-comfy")),
            ]
            .into_iter()
            .map(|(src, id, label)| {
                segment(id, source == src)
                    .h(px(24.0))
                    .px_2()
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_prompts_source(src, cx)))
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
            .child(div().text_base().font_weight(gpui::FontWeight::SEMIBOLD).child(t("prompts.title")))
            .child(tabs)
            .child(div().flex_grow_1())
            .child(
                round_button("prompts-dialog-close", 24.0)
                    .hover(|s| s.bg(theme::raised_hover()))
                    .child(icon(Icon::Close, 14.0, theme::text_dim()))
                    .on_click(cx.listener(|this, _, _, cx| this.close_prompts_dialog(cx))),
            );

        let dist_slider = full_text.then(|| {
            let frac = distance as f64 / MAX_DISTANCE as f64;
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(button("prompts-dist-minus").h(px(24.0)).px_1p5().text_xs().child("−").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.set_prompts_distance(distance.saturating_sub(DISTANCE_STEP), cx);
                    },
                )))
                .child(div().w(px(110.0)).child(self.slider(
                    "prompts-distance".into(),
                    frac,
                    crate::ui_controls::SliderStyle::on_chrome(),
                    None,
                    cx,
                    |this, f| {
                        let raw = (f * MAX_DISTANCE as f64).round() as usize;
                        let snapped = ((raw + DISTANCE_STEP / 2) / DISTANCE_STEP) * DISTANCE_STEP;
                        if let Some(d) = &mut this.prompts_dialog {
                            let next = snapped.min(MAX_DISTANCE);
                            if d.distance != next {
                                d.distance = next;
                                d.summary = aggregate(&d.corpus, &d.last_search_text, d.full_text, next);
                            }
                        }
                    },
                )))
                .child(button("prompts-dist-plus").h(px(24.0)).px_1p5().text_xs().child("+").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.set_prompts_distance((distance + DISTANCE_STEP).min(MAX_DISTANCE), cx);
                    },
                )))
                .child(
                    div()
                        .min_w(px(86.0))
                        .text_xs()
                        .text_color(theme::text_dim())
                        .child(tf("prompts.distance", &[("n", distance.to_string())])),
                )
        });

        let controls = div()
            .flex_none()
            .px_4()
            .py_2p5()
            .flex()
            .flex_col()
            .gap_2()
            .border_b_1()
            .border_color(theme::line())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(search))
                    .child(
                        button("prompts-full-text")
                            .h(px(28.0))
                            .px_2p5()
                            .text_xs()
                            .when(full_text, |b| b.bg(theme::raised_active()).text_color(theme::text()))
                            .child(t("prompts.full-text"))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_prompts_full_text(!full_text, cx))),
                    )
                    .children(dist_slider),
            )
            .child(div().text_xs().text_color(theme::text_faint()).child(if loading {
                t("prompts.loading").to_string()
            } else {
                tf("prompts.stats", &[("unique", thousands(summary.unique)), ("uses", thousands(summary.total_uses))])
            }));

        let total_rows = summary.rows.len();
        let shown_count = total_rows.min(MAX_SHOWN_ROWS);
        let list_body = if loading {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme::text_faint())
                .child(t("prompts.loading"))
                .into_any_element()
        } else if summary.rows.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme::text_faint())
                .child(t("prompts.empty"))
                .into_any_element()
        } else {
            div()
                .id("prompts-list-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .p_3()
                .flex()
                .flex_col()
                .gap_1p5()
                .children(summary.rows.into_iter().take(MAX_SHOWN_ROWS).enumerate().map(|(idx, stat)| {
                    let text_for_copy = stat.text.clone();
                    let text_for_filter = stat.text.clone();
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_2()
                        .p_2()
                        .rounded(px(theme::RADIUS))
                        .bg(theme::raised())
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(36.0))
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(theme::R_BADGE))
                                .bg(theme::raised_active())
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .text_center()
                                .child(thousands(stat.count)),
                        )
                        .child(div().flex_1().min_w_0().text_xs().text_color(theme::text_dim()).child(stat.text))
                        .child(
                            button(SharedString::from(format!("prompts-copy-{idx}")))
                                .h(px(24.0))
                                .px_1p5()
                                .flex_none()
                                .child(icon(Icon::Copy, 12.0, theme::text_dim()))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text_for_copy.clone()));
                                })),
                        )
                        .child(
                            button(SharedString::from(format!("prompts-show-{idx}")))
                                .h(px(24.0))
                                .px_2()
                                .flex_none()
                                .text_xs()
                                .child(t("prompts.show-gallery"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply_prompt_to_gallery(text_for_filter.clone(), source, cx);
                                })),
                        )
                }))
                .when(total_rows > MAX_SHOWN_ROWS, |d| {
                    d.child(div().pt_1().text_xs().text_color(theme::text_faint()).text_center().child(tf(
                        "prompts.more",
                        &[("shown", thousands(shown_count)), ("total", thousands(total_rows))],
                    )))
                })
                .into_any_element()
        };

        Some(
            modal_backdrop("prompts-dialog-backdrop")
                .p_4()
                .on_click(cx.listener(|this, _, _, cx| this.close_prompts_dialog(cx)))
                .child(
                    glass(theme::R_PANEL)
                        .id("prompts-dialog")
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .bg(gpui::Rgba { a: 1.0, ..theme::card() })
                        .w_full()
                        .max_w(px(760.0))
                        .h_full()
                        .max_h(px(640.0))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(glass_sheen(theme::R_PANEL))
                        .child(header)
                        .child(controls)
                        .child(list_body),
                )
                .into_any_element(),
        )
    }
}
