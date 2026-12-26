//! Detailed structured filter dialog with ComfyUI node rules and SQLite
//! autocomplete.

use gpui::{AnyElement, App, Context, Div, Entity, ScrollHandle, SharedString, Window, div, prelude::*, px};

use crate::app::Rosier;
use crate::assets::Icon;
use crate::i18n::t;
use crate::query::{NodeCmp, NodeOp, NodeRule, SearchFilter};
use crate::search::{SearchEvent, SearchInput};
use crate::theme;
use crate::ui::{button, glass, glass_sheen, icon, modal_backdrop, primary_button, round_button};

pub(crate) struct NodeRuleInputs {
    pub active: bool,
    pub op: NodeOp,
    pub node: Entity<SearchInput>,
    pub property: Entity<SearchInput>,
    pub cmp: NodeCmp,
    pub value: Entity<SearchInput>,
}

pub(crate) struct FilterDialogState {
    prompt: Entity<SearchInput>,
    prompt_ex: Entity<SearchInput>,
    negative: Entity<SearchInput>,
    negative_ex: Entity<SearchInput>,
    steps: Entity<SearchInput>,
    cfg: Entity<SearchInput>,
    sampler: Entity<SearchInput>,
    seed: Entity<SearchInput>,
    model: Entity<SearchInput>,
    model_hash: Entity<SearchInput>,
    size: Entity<SearchInput>,
    rating: Entity<SearchInput>,
    aesthetic: Entity<SearchInput>,
    hypernet: Entity<SearchInput>,
    date: Entity<SearchInput>,
    path: Entity<SearchInput>,
    folder: Entity<SearchInput>,
    favorite: Option<bool>,
    nsfw: Option<bool>,
    no_metadata: Option<bool>,
    node_rules: Vec<NodeRuleInputs>,
    ac_target: Option<(usize, bool)>,
    ac_items: Vec<String>,
    ac_seq: u64,
    scroll: ScrollHandle,
}

impl FilterDialogState {
    pub(crate) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        let fields = [
            &self.prompt,
            &self.prompt_ex,
            &self.negative,
            &self.negative_ex,
            &self.steps,
            &self.cfg,
            &self.sampler,
            &self.seed,
            &self.model,
            &self.model_hash,
            &self.size,
            &self.rating,
            &self.aesthetic,
            &self.hypernet,
            &self.date,
            &self.path,
            &self.folder,
        ];
        if fields.into_iter().any(|e| e.read(cx).is_focused(window)) {
            return true;
        }
        self.node_rules.iter().any(|r| {
            r.node.read(cx).is_focused(window)
                || r.property.read(cx).is_focused(window)
                || r.value.read(cx).is_focused(window)
        })
    }

    fn to_filter(&self, cx: &App) -> SearchFilter {
        let read = |e: &Entity<SearchInput>| e.read(cx).text();
        SearchFilter {
            prompt: read(&self.prompt),
            prompt_ex: read(&self.prompt_ex),
            negative: read(&self.negative),
            negative_ex: read(&self.negative_ex),
            steps: read(&self.steps),
            cfg: read(&self.cfg),
            sampler: read(&self.sampler),
            seed: read(&self.seed),
            model: read(&self.model),
            model_hash: read(&self.model_hash),
            size: read(&self.size),
            rating: read(&self.rating),
            aesthetic: read(&self.aesthetic),
            hypernet: read(&self.hypernet),
            date: read(&self.date),
            path: read(&self.path),
            folder: read(&self.folder),
            favorite: self.favorite,
            nsfw: self.nsfw,
            no_metadata: self.no_metadata,
            node_rules: self
                .node_rules
                .iter()
                .map(|r| NodeRule {
                    active: r.active,
                    op: r.op,
                    node: r.node.read(cx).text(),
                    property: r.property.read(cx).text(),
                    cmp: r.cmp,
                    value: r.value.read(cx).text(),
                })
                .collect(),
        }
    }
}

fn make_input(
    initial: &str,
    placeholder: &str,
    back: &gpui::FocusHandle,
    cx: &mut Context<Rosier>,
) -> Entity<SearchInput> {
    let initial = initial.to_string();
    let ph: SharedString = placeholder.to_string().into();
    let back = back.clone();
    cx.new(|cx| {
        let mut s = SearchInput::new(ph, back, cx).in_dialog();
        s.set_initial(&initial);
        s
    })
}

fn cmp_label(cmp: NodeCmp) -> &'static str {
    match cmp {
        NodeCmp::Contains => t("filter.cmp-contains"),
        NodeCmp::StartsWith => t("filter.cmp-starts"),
        NodeCmp::EndsWith => t("filter.cmp-ends"),
        NodeCmp::Equals => t("filter.cmp-equals"),
    }
}

fn labeled_field(label: &'static str, input: Entity<SearchInput>) -> Div {
    div()
        .flex_1()
        .min_w(px(180.0))
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_xs().text_color(theme::text_faint()).child(label))
        .child(input)
}

impl Rosier {
    fn make_node_rule_inputs(&self, rule: &NodeRule, idx: usize, cx: &mut Context<Self>) -> NodeRuleInputs {
        let node = make_input(&rule.node, t("filter.node-name"), &self.focus, cx);
        let property = make_input(&rule.property, t("filter.prop-name"), &self.focus, cx);
        let value = make_input(&rule.value, t("filter.prop-value"), &self.focus, cx);
        cx.subscribe(&node, move |this, _, ev, cx| {
            if matches!(ev, SearchEvent::Changed | SearchEvent::Enter) {
                this.refresh_node_autocomplete(idx, false, cx);
            }
        })
        .detach();
        cx.subscribe(&property, move |this, _, ev, cx| {
            if matches!(ev, SearchEvent::Changed | SearchEvent::Enter) {
                this.refresh_node_autocomplete(idx, true, cx);
            }
        })
        .detach();
        NodeRuleInputs { active: rule.active, op: rule.op, node, property, cmp: rule.cmp, value }
    }

    pub(crate) fn open_filter_dialog(&mut self, cx: &mut Context<Self>) {
        self.close_menus();
        let f = self.filter.clone();
        let back = self.focus.clone();
        let node_rules: Vec<NodeRuleInputs> =
            f.node_rules.iter().enumerate().map(|(i, r)| self.make_node_rule_inputs(r, i, cx)).collect();
        self.filter_dialog = Some(FilterDialogState {
            prompt: make_input(&f.prompt, "masterpiece, fox", &back, cx),
            prompt_ex: make_input(&f.prompt_ex, "bad hands", &back, cx),
            negative: make_input(&f.negative, "blurry", &back, cx),
            negative_ex: make_input(&f.negative_ex, "watermark", &back, cx),
            steps: make_input(&f.steps, ">=20 / 20..30", &back, cx),
            cfg: make_input(&f.cfg, "7 / 6..8", &back, cx),
            sampler: make_input(&f.sampler, "euler|dpm*", &back, cx),
            seed: make_input(&f.seed, "42 / 100-200", &back, cx),
            model: make_input(&f.model, "sdxl*", &back, cx),
            model_hash: make_input(&f.model_hash, "abcdef*", &back, cx),
            size: make_input(&f.size, "landscape / 16:9 / 512x?", &back, cx),
            rating: make_input(&f.rating, ">=4 / none", &back, cx),
            aesthetic: make_input(&f.aesthetic, ">=6.5", &back, cx),
            hypernet: make_input(&f.hypernet, "style*", &back, cx),
            date: make_input(&f.date, "2026-01-01..2026-12-31", &back, cx),
            path: make_input(&f.path, "trip/", &back, cx),
            folder: make_input(&f.folder, "outputs", &back, cx),
            favorite: f.favorite,
            nsfw: f.nsfw,
            no_metadata: f.no_metadata,
            node_rules,
            ac_target: None,
            ac_items: Vec::new(),
            ac_seq: 0,
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    pub(crate) fn close_filter_dialog(&mut self, cx: &mut Context<Self>) {
        self.filter_dialog = None;
        self.keys_back = true;
        cx.notify();
    }

    pub(crate) fn apply_filter_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.filter_dialog.take() else { return };
        let filter = dialog.to_filter(cx);
        self.keys_back = true;
        self.apply_filter(filter, cx);
    }

    pub(crate) fn clear_filter_dialog(&mut self, cx: &mut Context<Self>) {
        self.filter_dialog = None;
        self.keys_back = true;
        self.clear_all_filters(cx);
    }

    pub(crate) fn add_filter_node_rule(&mut self, cx: &mut Context<Self>) {
        let Some(idx) = self.filter_dialog.as_ref().map(|d| d.node_rules.len()) else { return };
        let inputs = self.make_node_rule_inputs(&NodeRule::default(), idx, cx);
        if let Some(d) = &mut self.filter_dialog {
            d.node_rules.push(inputs);
        }
        cx.notify();
    }

    pub(crate) fn remove_filter_node_rule(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.filter_dialog
            && idx < d.node_rules.len()
        {
            d.node_rules.remove(idx);
            d.ac_target = None;
            d.ac_items.clear();
            cx.notify();
        }
    }

    pub(crate) fn refresh_node_autocomplete(&mut self, rule_idx: usize, is_prop: bool, cx: &mut Context<Self>) {
        let Some(d) = &mut self.filter_dialog else { return };
        let Some(rule) = d.node_rules.get(rule_idx) else { return };
        let node_name = rule.node.read(cx).text();
        let prefix = if is_prop { rule.property.read(cx).text() } else { node_name.clone() };
        d.ac_target = Some((rule_idx, is_prop));
        d.ac_seq += 1;
        let seq = d.ac_seq;
        let db_path = self.db_path.clone();
        cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move {
                    let conn = crate::db::open(&db_path).ok()?;
                    if is_prop {
                        crate::db::comfy_prop_names(&conn, &node_name, &prefix, 8).ok()
                    } else {
                        crate::db::comfy_node_names(&conn, &prefix, 8).ok()
                    }
                })
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if let Some(d) = &mut this.filter_dialog
                    && d.ac_seq == seq
                {
                    d.ac_items = items;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn tri_state_row(
        &self,
        id: &'static str,
        label: &'static str,
        value: Option<bool>,
        setter: fn(&mut FilterDialogState, Option<bool>),
        cx: &mut Context<Self>,
    ) -> Div {
        let choices = [(None, t("filter.any")), (Some(true), t("filter.yes")), (Some(false), t("filter.no"))];
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().w(px(110.0)).text_xs().text_color(theme::text_dim()).child(label))
            .children(choices.into_iter().enumerate().map(|(k, (choice, text))| {
                let on = value == choice;
                div()
                    .id(SharedString::from(format!("{id}-{k}")))
                    .px_2()
                    .py_0p5()
                    .rounded(px(theme::R_BADGE))
                    .cursor_pointer()
                    .text_xs()
                    .bg(if on { theme::accent() } else { theme::raised() })
                    .text_color(if on { gpui::rgb(0xffffff) } else { theme::text_dim() })
                    .hover(|s| if on { s } else { s.bg(theme::raised_hover()) })
                    .child(text)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(d) = &mut this.filter_dialog {
                            setter(d, choice);
                            cx.notify();
                        }
                    }))
            }))
    }

    pub(crate) fn render_filter_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.filter_dialog.as_ref()?;
        let scroll = d.scroll.clone();
        let prompt_row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .child(labeled_field(t("filter.prompt"), d.prompt.clone()))
            .child(labeled_field(t("filter.prompt-ex"), d.prompt_ex.clone()));
        let neg_row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .child(labeled_field(t("filter.negative"), d.negative.clone()))
            .child(labeled_field(t("filter.negative-ex"), d.negative_ex.clone()));

        let param_grid = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(labeled_field(t("inspector.steps"), d.steps.clone()))
                    .child(labeled_field(t("inspector.cfg"), d.cfg.clone()))
                    .child(labeled_field(t("inspector.sampler"), d.sampler.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(labeled_field(t("inspector.seed"), d.seed.clone()))
                    .child(labeled_field(t("inspector.model"), d.model.clone()))
                    .child(labeled_field(t("inspector.model_hash"), d.model_hash.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(labeled_field(t("filter.size"), d.size.clone()))
                    .child(labeled_field(t("filter.rating"), d.rating.clone()))
                    .child(labeled_field(t("inspector.aesthetic"), d.aesthetic.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(labeled_field(t("filter.hypernet"), d.hypernet.clone()))
                    .child(labeled_field(t("filter.date"), d.date.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(labeled_field(t("filter.path"), d.path.clone()))
                    .child(labeled_field(t("filter.folder"), d.folder.clone())),
            );

        let flags = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(self.tri_state_row("filter-fav", t("side.favorites"), d.favorite, |d, v| d.favorite = v, cx))
            .child(self.tri_state_row("filter-nsfw", t("settings.nsfw"), d.nsfw, |d, v| d.nsfw = v, cx))
            .child(self.tri_state_row(
                "filter-nometa",
                t("filter.nometa"),
                d.no_metadata,
                |d, v| d.no_metadata = v,
                cx,
            ));

        let ac_target = d.ac_target;
        let ac_items = d.ac_items.clone();
        let node_rows: Vec<AnyElement> = d
            .node_rules
            .iter()
            .enumerate()
            .map(|(idx, r)| {
                let active = r.active;
                let op_label = r.op.label();
                let cmp_text = cmp_label(r.cmp);
                let show_ac = ac_target.is_some_and(|(ri, _)| ri == idx) && !ac_items.is_empty();
                let ac_is_prop = ac_target.is_some_and(|(_, p)| p);
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(px(theme::RADIUS))
                    .bg(theme::raised())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(
                                button(SharedString::from(format!("filter-node-active-{idx}")))
                                    .h(px(24.0))
                                    .px_1p5()
                                    .child(icon(
                                        Icon::Check,
                                        12.0,
                                        if active { theme::accent() } else { theme::text_faint() },
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(rule) =
                                            this.filter_dialog.as_mut().and_then(|d| d.node_rules.get_mut(idx))
                                        {
                                            rule.active = !rule.active;
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                button(SharedString::from(format!("filter-node-op-{idx}")))
                                    .h(px(24.0))
                                    .px_2()
                                    .text_xs()
                                    .child(op_label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(rule) =
                                            this.filter_dialog.as_mut().and_then(|d| d.node_rules.get_mut(idx))
                                        {
                                            rule.op = rule.op.next();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(div().flex_1().min_w(px(90.0)).child(r.node.clone()))
                            .child(div().flex_1().min_w(px(90.0)).child(r.property.clone()))
                            .child(
                                button(SharedString::from(format!("filter-node-cmp-{idx}")))
                                    .h(px(24.0))
                                    .px_2()
                                    .text_xs()
                                    .child(cmp_text)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(rule) =
                                            this.filter_dialog.as_mut().and_then(|d| d.node_rules.get_mut(idx))
                                        {
                                            rule.cmp = rule.cmp.next();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(div().flex_1().min_w(px(90.0)).child(r.value.clone()))
                            .child(
                                round_button(SharedString::from(format!("filter-node-rm-{idx}")), 24.0)
                                    .hover(|s| s.bg(theme::raised_hover()))
                                    .child(icon(Icon::Close, 12.0, theme::text_faint()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_filter_node_rule(idx, cx);
                                    })),
                            ),
                    )
                    .when(show_ac, |el| {
                        el.child(div().flex().flex_row().flex_wrap().gap_1().children(ac_items.iter().enumerate().map(
                            |(k, name)| {
                                let picked = name.clone();
                                div()
                                    .id(SharedString::from(format!("filter-ac-{idx}-{k}")))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(theme::R_BADGE))
                                    .bg(theme::raised_active())
                                    .hover(|s| s.bg(theme::raised_hover()))
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(theme::text())
                                    .child(name.clone())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(d) = &mut this.filter_dialog
                                            && let Some(rule) = d.node_rules.get(idx)
                                        {
                                            let target = if ac_is_prop { &rule.property } else { &rule.node };
                                            target.update(cx, |s, cx| {
                                                s.set_initial(&picked);
                                                cx.notify();
                                            });
                                            d.ac_items.clear();
                                            cx.notify();
                                        }
                                    }))
                            },
                        )))
                    })
                    .into_any_element()
            })
            .collect();

        let header = div()
            .flex_none()
            .px_4()
            .py_3()
            .flex()
            .flex_row()
            .items_center()
            .border_b_1()
            .border_color(theme::line())
            .child(div().flex_grow_1().text_base().font_weight(gpui::FontWeight::SEMIBOLD).child(t("filter.title")))
            .child(
                round_button("filter-dialog-close", 24.0)
                    .hover(|s| s.bg(theme::raised_hover()))
                    .child(icon(Icon::Close, 14.0, theme::text_dim()))
                    .on_click(cx.listener(|this, _, _, cx| this.close_filter_dialog(cx))),
            );

        let body = div()
            .id("filter-dialog-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(prompt_row)
            .child(neg_row)
            .child(
                div()
                    .pt_1()
                    .border_t_1()
                    .border_color(theme::line())
                    .text_xs()
                    .text_color(theme::text_faint())
                    .child(t("filter.params")),
            )
            .child(param_grid)
            .child(
                div()
                    .pt_1()
                    .border_t_1()
                    .border_color(theme::line())
                    .text_xs()
                    .text_color(theme::text_faint())
                    .child(t("filter.flags")),
            )
            .child(flags)
            .child(
                div()
                    .pt_1()
                    .border_t_1()
                    .border_color(theme::line())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_xs().text_color(theme::text_faint()).child(t("filter.comfy-nodes")))
                    .child(
                        button("filter-add-node")
                            .h(px(24.0))
                            .px_2()
                            .text_xs()
                            .child(icon(Icon::Plus, 12.0, theme::text_dim()))
                            .child(t("filter.add-node"))
                            .on_click(cx.listener(|this, _, _, cx| this.add_filter_node_rule(cx))),
                    ),
            )
            .children(node_rows);

        let footer = div()
            .flex_none()
            .px_4()
            .py_3()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(theme::line())
            .child(
                button("filter-dialog-clear")
                    .child(t("filter.clear"))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_filter_dialog(cx))),
            )
            .child(button("filter-dialog-save-query").child(t("saved_query.save-current")).on_click(cx.listener(
                |this, _, window, cx| {
                    this.apply_filter_dialog(cx);
                    this.open_save_query_dialog(window, cx);
                },
            )))
            .child(div().flex_grow_1())
            .child(
                button("filter-dialog-cancel")
                    .child(t("remove.cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_filter_dialog(cx))),
            )
            .child(
                primary_button("filter-dialog-apply", t("filter.apply"))
                    .on_click(cx.listener(|this, _, _, cx| this.apply_filter_dialog(cx))),
            );

        Some(
            modal_backdrop("filter-dialog-backdrop")
                .p_4()
                .on_click(cx.listener(|this, _, _, cx| this.close_filter_dialog(cx)))
                .child(
                    glass(theme::R_PANEL)
                        .id("filter-dialog")
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .bg(gpui::Rgba { a: 1.0, ..theme::card() })
                        .w_full()
                        .max_w(px(720.0))
                        .h_full()
                        .max_h(px(620.0))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(glass_sheen(theme::R_PANEL))
                        .child(header)
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}
