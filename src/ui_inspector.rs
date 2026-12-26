//! The library's right-side metadata inspector panel, showing details and quick
//! actions for the selected tile without leaving the grid.

use gpui::{AnyElement, ClipboardItem, Context, FontWeight, SharedString, div, prelude::*, px};

use crate::app::Rosier;
use crate::assets::Icon;
use crate::i18n::{clock, human_size, t, tf};
use crate::media::Kind;
use crate::theme;
use crate::ui::{glass, glass_sheen, icon, round_button, tip};
use crate::ui_scrollbar::Bar;

impl Rosier {
    pub(crate) fn render_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let header = div()
            .flex_none()
            .h(px(36.0))
            .px_3()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme::line())
            .child(icon(Icon::Info, 14.0, theme::text_dim()))
            .child(
                div()
                    .flex_grow_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(t("inspector.title")),
            )
            .child(
                round_button("inspector-close", 22.0)
                    .hover(|s| s.bg(theme::raised_hover()))
                    .tooltip(tip(t("tip.inspector")))
                    .child(icon(Icon::Close, 12.0, theme::text_dim()))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_inspector(cx))),
            );

        let content: AnyElement = match self.selected.and_then(|i| self.lib.entries.get(i).map(|e| (i, e))) {
            None => div()
                .flex_grow_1()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .text_xs()
                .text_color(theme::text_faint())
                .child(t("inspector.empty"))
                .into_any_element(),
            Some((i, entry)) => {
                let name = entry.path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
                let folder = entry.path.parent().map(crate::media::shown);
                let path_str = entry.path.to_string_lossy().into_owned();
                let mut meta_parts = Vec::new();
                if let Some(&(w, h)) = self.lib.shapes.get(&entry.id)
                    && w > 0
                    && h > 0
                {
                    meta_parts.push(format!("{w} × {h}"));
                }
                meta_parts.push(human_size(entry.size));
                if entry.kind == Kind::Video
                    && let Some(dur) = self.lib.duration(i)
                {
                    meta_parts.push(clock(dur));
                }

                let is_fav = self.lib.is_favorite(i);
                let is_nsfw = self.lib.is_nsfw(i);
                let stars = self.lib.rating(i);
                let actions = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(
                        round_button("inspector-fav", 26.0)
                            .hover(|s| s.bg(theme::raised_hover()))
                            .tooltip(tip(t("side.favorites")))
                            .child(icon(
                                if is_fav { Icon::HeartFill } else { Icon::Heart },
                                14.0,
                                if is_fav { theme::accent() } else { theme::text_dim() },
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_favorite(i, cx))),
                    )
                    .child(div().flex().flex_row().items_center().children((1..=5u8).map(|n| {
                        let on = n <= stars;
                        round_button(("inspector-star", usize::from(n)), 22.0)
                            .hover(|s| s.bg(theme::raised_hover()))
                            .child(icon(
                                if on { Icon::StarFill } else { Icon::Star },
                                13.0,
                                if on { theme::star() } else { theme::text_faint() },
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = if stars == n { 0 } else { n };
                                this.set_rating(i, next, cx);
                            }))
                    })))
                    .child(
                        div()
                            .id("inspector-nsfw")
                            .px_1p5()
                            .h(px(22.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(theme::R_BADGE))
                            .cursor_pointer()
                            .bg(if is_nsfw { theme::raised_active() } else { theme::raised() })
                            .hover(|s| s.bg(theme::raised_hover()))
                            .tooltip(tip(t("tip.toggle_nsfw")))
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_nsfw { theme::danger() } else { theme::text_dim() })
                            .child("NSFW")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_nsfw(i, cx);
                            })),
                    )
                    .child(div().flex_grow_1())
                    .child(
                        round_button("inspector-copy-path", 26.0)
                            .hover(|s| s.bg(theme::raised_hover()))
                            .tooltip(tip(t("inspector.copy_path")))
                            .child(icon(Icon::Copy, 14.0, theme::text_dim()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(path_str.clone()));
                                this.flash_note(t("note.copied").to_string(), cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        round_button("inspector-open", 26.0)
                            .hover(|s| s.bg(theme::raised_hover()))
                            .tooltip(tip(t("inspector.open")))
                            .child(icon(Icon::External, 14.0, theme::text_dim()))
                            .on_click(cx.listener(move |this, _, _, cx| this.open(i, cx))),
                    );

                let loaded = self
                    .browse_info
                    .as_ref()
                    .filter(|(id, ver, _)| *id == entry.id && ver.same_as(entry.version()))
                    .map(|(_, _, info)| info);

                let ai_section = loaded.and_then(|info| info.generation.as_ref()).map(|g| {
                    let structured: Vec<(&'static str, String)> = [
                        (t("inspector.model"), g.model.clone()),
                        (t("inspector.model_hash"), g.model_hash.clone()),
                        (t("inspector.steps"), g.steps.map(|v| v.to_string())),
                        (t("inspector.cfg"), g.cfg_scale.map(|v| format!("{v}"))),
                        (t("inspector.sampler"), g.sampler.clone()),
                        (t("inspector.seed"), g.seed.map(|v| v.to_string())),
                        (t("inspector.aesthetic"), g.aesthetic.map(|v| format!("{v}"))),
                        (t("inspector.clip_skip"), g.clip_skip.map(|v| v.to_string())),
                    ]
                    .into_iter()
                    .filter_map(|(k, v)| v.map(|val| (k, val)))
                    .collect();

                    let wf_copy = g.workflow_json.as_ref().map(|wf| {
                        let copied = wf.clone();
                        round_button("inspector-copy-workflow", 22.0)
                            .hover(|s| s.bg(theme::raised_hover()))
                            .tooltip(tip(t("inspector.workflow_copy")))
                            .child(icon(Icon::Copy, 13.0, theme::text_dim()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                                this.flash_note(t("note.copied").to_string(), cx);
                                cx.notify();
                            }))
                    });

                    let nodes_open = self.inspector_nodes_open;
                    let nodes_section =
                        (!g.nodes.is_empty()).then(|| {
                            let count = g.nodes.len();
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .pt_1()
                                .border_t_1()
                                .border_color(theme::line())
                                .child(
                                    div()
                                        .id("inspector-comfy-toggle")
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .py_0p5()
                                        .cursor_pointer()
                                        .rounded(px(theme::R_SMALL))
                                        .hover(|s| s.bg(theme::raised_hover()))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.inspector_nodes_open = !this.inspector_nodes_open;
                                            cx.notify();
                                        }))
                                        .child(icon(Icon::Chevron, 12.0, theme::text_faint()))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::text_dim())
                                                .child(tf("inspector.comfy_nodes", &[("n", count.to_string())])),
                                        ),
                                )
                                .when(nodes_open, |d| {
                                    d.children(g.nodes.iter().enumerate().map(|(ni, node)| {
                                        let node_name_hdr = node.name.clone();
                                        let node_name_prop_base = node.name.clone();
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .p_1p5()
                                            .rounded(px(theme::R_SMALL))
                                            .bg(theme::raised())
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_xs()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme::text())
                                                            .child(format!("{} (#{})", node.name, node.node_id)),
                                                    )
                                                    .child(
                                                        round_button(
                                                            SharedString::from(format!("comfy-filter-node-{ni}")),
                                                            18.0,
                                                        )
                                                        .hover(|s| s.bg(theme::raised_hover()))
                                                        .tooltip(tip(t("inspector.filter_node")))
                                                        .child(icon(Icon::Search, 11.0, theme::text_faint()))
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            this.add_comfy_node_filter(
                                                                node_name_hdr.clone(),
                                                                String::new(),
                                                                String::new(),
                                                                cx,
                                                            );
                                                        })),
                                                    ),
                                            )
                                            .children(node.properties.iter().enumerate().map(|(pi, (k, v))| {
                                                let copied = v.clone();
                                                let f_node = node_name_prop_base.clone();
                                                let f_prop = k.clone();
                                                let f_val = v.clone();
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_start()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .id(SharedString::from(format!("comfy-prop-{ni}-{pi}")))
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_row()
                                                            .gap_1()
                                                            .cursor_pointer()
                                                            .rounded(px(theme::R_BADGE))
                                                            .hover(|s| s.bg(theme::raised_hover()))
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                                    copied.clone(),
                                                                ));
                                                                this.flash_note(t("note.copied").to_string(), cx);
                                                                cx.notify();
                                                            }))
                                                            .child(
                                                                div()
                                                                    .flex_none()
                                                                    .text_xs()
                                                                    .text_color(theme::text_faint())
                                                                    .child(format!("{k}:")),
                                                            )
                                                            .child(
                                                                div()
                                                                    .min_w_0()
                                                                    .text_xs()
                                                                    .text_color(theme::text_dim())
                                                                    .line_clamp(2)
                                                                    .child(v.clone()),
                                                            ),
                                                    )
                                                    .child(
                                                        round_button(
                                                            SharedString::from(format!("comfy-filter-prop-{ni}-{pi}")),
                                                            18.0,
                                                        )
                                                        .hover(|s| s.bg(theme::raised_hover()))
                                                        .tooltip(tip(t("inspector.filter_node")))
                                                        .child(icon(Icon::Search, 10.0, theme::text_faint()))
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            this.add_comfy_node_filter(
                                                                f_node.clone(),
                                                                f_prop.clone(),
                                                                f_val.clone(),
                                                                cx,
                                                            );
                                                        })),
                                                    )
                                            }))
                                    }))
                                })
                        });

                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .pt_2()
                        .border_t_1()
                        .border_color(theme::line())
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(px(theme::R_BADGE))
                                        .bg(theme::raised())
                                        .text_xs()
                                        .text_color(theme::text_dim())
                                        .child(g.tool.clone()),
                                )
                                .children(wf_copy),
                        )
                        .children((!structured.is_empty()).then(|| {
                            div().flex().flex_col().gap_0p5().children(structured.into_iter().map(|(label, val)| {
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_start()
                                    .justify_between()
                                    .gap_2()
                                    .child(div().flex_none().text_xs().text_color(theme::text_faint()).child(label))
                                    .child(div().min_w_0().text_xs().text_color(theme::text()).child(val))
                            }))
                        }))
                        .children(
                            (!g.prompt.is_empty()).then(|| {
                                copy_block("inspector-copy-prompt", t("info.prompt"), g.prompt.clone(), 8, cx)
                            }),
                        )
                        .children(
                            g.negative.as_ref().map(|neg| {
                                copy_block("inspector-copy-negative", t("info.negative"), neg.clone(), 4, cx)
                            }),
                        )
                        .children(
                            g.settings.as_ref().map(|s| {
                                copy_block("inspector-copy-settings", t("inspector.settings"), s.clone(), 4, cx)
                            }),
                        )
                        .children(nodes_section)
                });

                let exif_rows: Vec<(&'static str, String)> = loaded.map_or_default(|info| {
                    [
                        (t("info.camera"), info.camera.clone()),
                        (t("info.lens"), info.lens.clone()),
                        (t("info.exposure"), info.exposure.clone()),
                        (t("info.taken"), info.taken.clone()),
                        (
                            t("info.canvas"),
                            info.canvas.map(|(w, h)| tf("info.reduced", &[("size", format!("{w} × {h}"))])),
                        ),
                    ]
                    .into_iter()
                    .filter_map(|(label, val)| val.map(|v| (label, v)))
                    .collect()
                });

                let comic_rows: Vec<(&'static str, String)> =
                    loaded.and_then(|info| info.comic.as_ref()).map_or_default(|c| {
                        [
                            (t("info.series"), c.series.clone()),
                            (t("info.title"), c.title.clone()),
                            (t("info.by"), c.by.clone()),
                            (t("info.summary"), c.summary.clone()),
                        ]
                        .into_iter()
                        .filter_map(|(label, val)| val.map(|v| (label, v)))
                        .collect()
                    });

                let detail_rows = (!exif_rows.is_empty() || !comic_rows.is_empty()).then(|| {
                    div().flex().flex_col().gap_1p5().pt_2().border_t_1().border_color(theme::line()).children(
                        exif_rows.into_iter().chain(comic_rows).map(|(label, val)| {
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(div().text_xs().text_color(theme::text_faint()).child(label))
                                .child(div().text_xs().text_color(theme::text()).child(val))
                        }),
                    )
                });

                let attached_tags = self.lib.tags_of(i);
                let draft = self.inspector_tag_input.read(cx).text().trim().to_lowercase();
                let suggestions: Vec<crate::tags::Tag> = self
                    .lib
                    .tags
                    .iter()
                    .filter(|t| !attached_tags.iter().any(|a| a.id == t.id))
                    .filter(|t| draft.is_empty() || t.name.to_lowercase().contains(&draft))
                    .take(6)
                    .cloned()
                    .collect();
                let tags_section = div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::line())
                    .child(div().text_xs().text_color(theme::text_faint()).child(t("side.tags")))
                    .when(!attached_tags.is_empty(), |d| {
                        d.child(div().flex().flex_row().flex_wrap().gap_1().children(
                            attached_tags.into_iter().enumerate().map(|(k, tag)| {
                                let tag_id = tag.id;
                                div()
                                    .id(("inspector-tag-rm", k))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(theme::R_BADGE))
                                    .bg(theme::raised_active())
                                    .hover(|s| s.bg(theme::raised_hover()))
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(theme::text())
                                    .child(format!("#{}", tag.name))
                                    .child(icon(Icon::Close, 10.0, theme::text_faint()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_tag_from_item(i, tag_id, cx);
                                    }))
                            }),
                        ))
                    })
                    .child(self.inspector_tag_input.clone())
                    .when(!suggestions.is_empty(), |d| {
                        d.child(div().flex().flex_row().flex_wrap().gap_1().children(
                            suggestions.into_iter().enumerate().map(|(k, tag)| {
                                let tag_id = tag.id;
                                div()
                                    .id(("inspector-tag-add", k))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(theme::R_BADGE))
                                    .bg(theme::raised())
                                    .hover(|s| s.bg(theme::raised_hover()))
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(theme::text_dim())
                                    .child(format!("+{}", tag.name))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.attach_existing_tag(i, tag_id, cx);
                                    }))
                            }),
                        ))
                    });

                let scroll_area = div()
                    .id("inspector-body")
                    .flex_grow_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.inspector_scroll)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(theme::text()).child(name),
                            )
                            .children(folder.map(|f| div().text_xs().text_color(theme::text_faint()).child(f)))
                            .child(div().text_xs().text_color(theme::text_dim()).child(meta_parts.join(" · "))),
                    )
                    .child(actions)
                    .child(tags_section)
                    .children(ai_section)
                    .children(detail_rows);
                div()
                    .relative()
                    .flex_grow_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(scroll_area)
                    .child(
                        self.scroll_scrollbar(Bar::Inspector, &self.inspector_scroll, cx)
                            .top(px(4.0))
                            .bottom(px(4.0))
                            .right(px(2.0)),
                    )
                    .into_any_element()
            }
        };

        glass(theme::R_PANEL)
            .id("inspector")
            .relative()
            .flex_none()
            .w(px(self.inspector_shown))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(glass_sheen(theme::R_PANEL))
            .child(header)
            .child(content)
            .into_any_element()
    }
}

fn copy_block(
    id: &'static str,
    label: &'static str,
    text: String,
    lines: usize,
    cx: &mut Context<Rosier>,
) -> AnyElement {
    let copied = text.clone();
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(div().text_xs().text_color(theme::text_faint()).child(label))
                .child(
                    round_button(SharedString::from(id), 22.0)
                        .hover(|s| s.bg(theme::raised_hover()))
                        .tooltip(tip(t("info.copy")))
                        .child(icon(Icon::Copy, 13.0, theme::text_dim()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                            this.flash_note(t("note.copied").to_string(), cx);
                            cx.notify();
                        })),
                ),
        )
        .child(div().text_xs().text_color(theme::text()).line_clamp(lines).child(crate::ai_meta::shown(&text)))
        .into_any_element()
}
