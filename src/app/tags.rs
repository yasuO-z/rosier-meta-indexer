//! Custom tag operations, sidebar tag filtering, multi-selection and bulk
//! actions in the library browser.

use std::collections::HashSet;

use gpui::Context;

use super::{Mark, Rosier};
use crate::library::Scope;
use crate::nsfw::NsfwState;

impl Rosier {
    /// Replaces an optimistic temporary tag id with its persisted SQLite row id.
    pub(crate) fn remap_tag_id(&mut self, temp_id: i64, real_id: i64, cx: &mut Context<Self>) {
        self.lib.remap_tag_id(temp_id, real_id);
        for id in &mut self.tag_filter {
            if *id == temp_id {
                *id = real_id;
            }
        }
        let mut seen = HashSet::new();
        self.tag_filter.retain(|id| seen.insert(*id));
        if let Some((tid, _)) = &mut self.tag_menu
            && *tid == temp_id
        {
            *tid = real_id;
        }
        if let Some(crate::ui_tags::TagDialog::Rename(tid)) = &mut self.tag_dialog
            && *tid == temp_id
        {
            *tid = real_id;
        }
        cx.notify();
    }

    pub(crate) fn toggle_tag_filter(&mut self, tag_id: i64, cx: &mut Context<Self>) {
        if let Some(pos) = self.tag_filter.iter().position(|&id| id == tag_id) {
            self.tag_filter.remove(pos);
        } else {
            self.tag_filter.push(tag_id);
        }
        self.recompute_shown();
        self.selected = None;
        cx.notify();
    }

    pub(crate) fn toggle_tag_mode(&mut self, cx: &mut Context<Self>) {
        self.tag_mode = self.tag_mode.toggle();
        if !self.tag_filter.is_empty() {
            self.recompute_shown();
        }
        cx.notify();
    }

    pub(crate) fn clear_tag_filter(&mut self, cx: &mut Context<Self>) {
        if self.tag_filter.is_empty() {
            return;
        }
        self.tag_filter.clear();
        self.recompute_shown();
        cx.notify();
    }

    /// Expands `targets` with paired RAW files while stacked and deduplicates.
    fn expand_tag_targets(&self, targets: &[usize]) -> Vec<usize> {
        let mut out = Vec::with_capacity(targets.len());
        let mut seen = HashSet::new();
        for &i in targets {
            if seen.insert(i) {
                out.push(i);
            }
            for raw in self.raws_with(i) {
                if seen.insert(raw) {
                    out.push(raw);
                }
            }
        }
        out
    }

    /// Normalizes `raw_name`, creates the tag if absent, and attaches it to
    /// `targets` (plus stacked RAW siblings).
    pub(crate) fn create_or_attach_tag(
        &mut self,
        raw_name: &str,
        targets: &[usize],
        cx: &mut Context<Self>,
    ) -> Option<i64> {
        let name = crate::tags::normalize(raw_name)?;
        let expanded = self.expand_tag_targets(targets);
        let (tag, created) = self.lib.create_local_tag(name.clone());
        let mut attached_ids = Vec::new();
        for i in expanded {
            if let Some(item_id) = self.lib.add_tag_to(i, tag.id)
                && crate::library::kept(item_id)
                && !self.in_private_source(&self.lib.entries[i].path)
            {
                attached_ids.push(item_id);
            }
        }
        if created {
            if !self.private {
                self.save(Mark::TagCreate { temp_id: tag.id, name, items: attached_ids });
            }
        } else {
            for item_id in attached_ids {
                self.save(Mark::TagAdd(item_id, tag.id));
            }
        }
        if !self.tag_filter.is_empty() {
            self.recompute_keeping_place();
        }
        cx.notify();
        Some(tag.id)
    }

    pub(crate) fn add_tag_to_selected(&mut self, raw_name: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.selected {
            self.create_or_attach_tag(raw_name, &[i], cx);
        }
    }

    pub(crate) fn attach_existing_tag(&mut self, i: usize, tag_id: i64, cx: &mut Context<Self>) {
        let expanded = self.expand_tag_targets(&[i]);
        let mut changed = false;
        for idx in expanded {
            if let Some(item_id) = self.lib.add_tag_to(idx, tag_id) {
                changed = true;
                if crate::library::kept(item_id) && !self.in_private_source(&self.lib.entries[idx].path) {
                    self.save(Mark::TagAdd(item_id, tag_id));
                }
            }
        }
        if changed {
            if !self.tag_filter.is_empty() {
                self.recompute_keeping_place();
            }
            cx.notify();
        }
    }

    pub(crate) fn remove_tag_from_item(&mut self, i: usize, tag_id: i64, cx: &mut Context<Self>) {
        let expanded = self.expand_tag_targets(&[i]);
        let mut changed = false;
        for idx in expanded {
            if let Some(item_id) = self.lib.remove_tag_from(idx, tag_id) {
                changed = true;
                if crate::library::kept(item_id) && !self.in_private_source(&self.lib.entries[idx].path) {
                    self.save(Mark::TagRemove(item_id, tag_id));
                }
            }
        }
        if changed {
            if !self.tag_filter.is_empty() {
                self.recompute_keeping_place();
            }
            cx.notify();
        }
    }

    pub(crate) fn rename_tag(
        &mut self,
        tag_id: i64,
        raw_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let Some(name) = crate::tags::normalize(raw_name) else {
            return Err("tags.name-placeholder");
        };
        if !self.lib.rename_tag_local(tag_id, name.clone()) {
            return Err("tags.duplicate");
        }
        self.save(Mark::TagRename(tag_id, name));
        cx.notify();
        Ok(())
    }

    pub(crate) fn delete_tag(&mut self, tag_id: i64, cx: &mut Context<Self>) {
        if !self.lib.delete_tag_local(tag_id) {
            return;
        }
        let filtered = self.tag_filter.contains(&tag_id);
        self.tag_filter.retain(|&id| id != tag_id);
        if self.tag_menu.is_some_and(|(id, _)| id == tag_id) {
            self.tag_menu = None;
        }
        self.save(Mark::TagDelete(tag_id));
        if filtered {
            self.recompute_shown();
        }
        cx.notify();
    }

    // ---- Multi-select & bulk actions ----

    pub(crate) fn toggle_select_tile(&mut self, i: usize, cx: &mut Context<Self>) {
        if !self.selected_set.insert(i) {
            self.selected_set.remove(&i);
        }
        self.selected = Some(i);
        self.selection_anchor = Some(i);
        self.side_cursor = None;
        cx.notify();
    }

    pub(crate) fn range_select_tile(&mut self, i: usize, cx: &mut Context<Self>) {
        let anchor = self.selection_anchor.or(self.selected).unwrap_or(i);
        let a = self.shown.iter().position(|&k| k == anchor);
        let b = self.shown.iter().position(|&k| k == i);
        if let (Some(a), Some(b)) = (a, b) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            for &entry in &self.shown[lo..=hi] {
                self.selected_set.insert(entry);
            }
        } else {
            self.selected_set.insert(i);
        }
        self.selected = Some(i);
        self.selection_anchor = Some(anchor);
        self.side_cursor = None;
        cx.notify();
    }

    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected_set = self.shown.iter().copied().collect();
        self.selection_anchor = self.shown.first().copied();
        if self.selected.is_none() {
            self.selected = self.shown.first().copied();
        }
        cx.notify();
    }

    pub(crate) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.selected_set.is_empty() && self.selection_anchor.is_none() {
            return;
        }
        self.selected_set.clear();
        self.selection_anchor = None;
        cx.notify();
    }

    /// Expanded entry indices for all multi-selected tiles (bursts + RAW pairs).
    pub(crate) fn bulk_targets(&self) -> Vec<usize> {
        let mut tiles: Vec<usize> = self.selected_set.iter().copied().collect();
        tiles.sort_unstable();
        let opened = self.stacks.opened(&tiles);
        self.expand_tag_targets(&opened)
    }

    pub(crate) fn bulk_set_rating(&mut self, stars: u8, cx: &mut Context<Self>) {
        let targets = self.bulk_targets();
        if targets.is_empty() {
            return;
        }
        for i in targets {
            if let Some((id, s)) = self.lib.set_rating(i, stars) {
                self.save(Mark::Rating(id, s));
            }
        }
        if self.scope == Scope::Rated {
            self.recompute_keeping_place();
        }
        cx.notify();
    }

    pub(crate) fn bulk_set_favorite(&mut self, on: bool, cx: &mut Context<Self>) {
        let targets = self.bulk_targets();
        if targets.is_empty() {
            return;
        }
        for i in targets {
            if self.lib.is_favorite(i) != on
                && let Some((id, now)) = self.lib.toggle_favorite(i)
            {
                self.save(Mark::Favorite(id, now));
            }
        }
        if self.scope == Scope::Favorites {
            self.recompute_keeping_place();
        }
        cx.notify();
    }

    pub(crate) fn bulk_set_nsfw(&mut self, nsfw: bool, cx: &mut Context<Self>) {
        let targets = self.bulk_targets();
        if targets.is_empty() {
            return;
        }
        let state = if nsfw { NsfwState::ManualNsfw } else { NsfwState::ManualSfw };
        let mut changed = Vec::new();
        for i in targets {
            if self.lib.nsfw_state(i) != Some(state)
                && let Some((id, _)) = self.lib.set_nsfw(i, Some(state))
            {
                self.save(Mark::Nsfw(id, Some(state)));
                changed.push(i);
            }
        }
        if !changed.is_empty() {
            self.invalidate_nsfw_tiles(&changed, cx);
            if self.settings.hide_nsfw {
                self.recompute_keeping_place();
            }
            cx.notify();
        }
    }

    pub(crate) fn bulk_add_tag(&mut self, raw_name: &str, cx: &mut Context<Self>) {
        let targets = self.bulk_targets();
        if targets.is_empty() {
            return;
        }
        self.create_or_attach_tag(raw_name, &targets, cx);
    }

    pub(crate) fn bulk_remove_tag(&mut self, tag_id: i64, cx: &mut Context<Self>) {
        let targets = self.bulk_targets();
        if targets.is_empty() {
            return;
        }
        let mut changed = false;
        for i in targets {
            if let Some(item_id) = self.lib.remove_tag_from(i, tag_id) {
                changed = true;
                if crate::library::kept(item_id) && !self.in_private_source(&self.lib.entries[i].path) {
                    self.save(Mark::TagRemove(item_id, tag_id));
                }
            }
        }
        if changed {
            if !self.tag_filter.is_empty() {
                self.recompute_keeping_place();
            }
            cx.notify();
        }
    }

    /// Tags present on every currently multi-selected tile (for bulk removal pills).
    pub(crate) fn bulk_common_tags(&self) -> Vec<crate::tags::Tag> {
        let mut iter = self.selected_set.iter().copied();
        let Some(first) = iter.next() else { return Vec::new() };
        let Some(first_id) = self.lib.entries.get(first).map(|e| e.id) else { return Vec::new() };
        let mut common: HashSet<i64> =
            self.lib.item_tags.get(&first_id).map_or_default(|v| v.iter().copied().collect());
        for i in iter {
            let Some(id) = self.lib.entries.get(i).map(|e| e.id) else { continue };
            match self.lib.item_tags.get(&id) {
                Some(tags) => common.retain(|t| tags.contains(t)),
                None => {
                    common.clear();
                    break;
                }
            }
            if common.is_empty() {
                break;
            }
        }
        let mut out: Vec<crate::tags::Tag> =
            common.into_iter().filter_map(|id| self.lib.tag_by_id(id).cloned()).collect();
        out.sort_by_key(|a| a.name.to_lowercase());
        out
    }
}
