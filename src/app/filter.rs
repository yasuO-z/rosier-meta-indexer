//! Hybrid search filter state and asynchronous ComfyUI node query execution.

use gpui::{Context, ListOffset, px};

use super::Rosier;
use crate::db;
use crate::query::{FilterChip, NodeCmp, NodeOp, NodeRule, SearchFilter};

impl Rosier {
    /// Recomputes `node_matches` from SQLite whenever ComfyUI node filter rules
    /// are active, then refreshes the grid.
    pub(crate) fn refresh_node_matches(&mut self, cx: &mut Context<Self>) {
        if !self.filter.has_node_rules() {
            self.node_query_seq += 1;
            self.node_matches = None;
            self.recompute_shown();
            cx.notify();
            return;
        }
        self.node_query_seq += 1;
        let seq = self.node_query_seq;
        let db_path = self.db_path.clone();
        let rules = self.filter.node_rules.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let conn = db::open(&db_path)?;
                    db::query_comfy_nodes(&conn, &rules)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.node_query_seq != seq {
                    return;
                }
                match res {
                    Ok(hits) => this.node_matches = Some(hits),
                    Err(e) => {
                        log::warn!("ComfyUI node query failed: {e:#}");
                        this.node_matches = Some(std::collections::HashSet::new());
                    }
                }
                this.recompute_shown();
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn apply_filter(&mut self, filter: SearchFilter, cx: &mut Context<Self>) {
        self.filter = filter;
        self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) });
        self.selected = None;
        self.refresh_node_matches(cx);
    }

    pub(crate) fn remove_filter_chip(&mut self, chip: FilterChip, cx: &mut Context<Self>) {
        self.filter.remove_chip(chip);
        self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) });
        self.selected = None;
        self.refresh_node_matches(cx);
    }

    pub(crate) fn clear_all_filters(&mut self, cx: &mut Context<Self>) {
        self.filter = SearchFilter::default();
        self.node_query_seq += 1;
        self.node_matches = None;
        self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) });
        self.selected = None;
        self.recompute_shown();
        cx.notify();
    }

    /// Appends an active ComfyUI node filter rule from the inspector (one-click
    /// filter) and executes it immediately.
    pub(crate) fn add_comfy_node_filter(
        &mut self,
        node: String,
        property: String,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let rule = NodeRule {
            active: true,
            op: NodeOp::And,
            node: node.trim().to_string(),
            property: property.trim().to_string(),
            cmp: NodeCmp::Equals,
            value: value.trim().to_string(),
        };
        if !rule.is_effective() || self.filter.node_rules.contains(&rule) {
            return;
        }
        self.filter.node_rules.push(rule);
        self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.0) });
        self.selected = None;
        self.refresh_node_matches(cx);
    }
}
