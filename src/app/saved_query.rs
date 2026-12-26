//! Saved query actions: capture, persist, rename, delete, and restore.

use std::collections::HashSet;

use gpui::Context;

use super::{Mark, Rosier, Screen, now_secs};
use crate::library::{Dir, KindFilter, Scope, SortBy, Subfolders};
use crate::query::Query;
use crate::saved_query::{SavedQueryPayload, SavedScope, normalize_name};

impl Rosier {
    /// Replaces an optimistic temporary saved query id with its persisted SQLite id.
    pub(crate) fn remap_saved_query_id(&mut self, temp_id: i64, real_id: i64, cx: &mut Context<Self>) {
        self.lib.remap_saved_query_id(temp_id, real_id);
        if let Some((qid, _)) = &mut self.saved_query_menu
            && *qid == temp_id
        {
            *qid = real_id;
        }
        if let Some(crate::ui_saved_query::SavedQueryDialog::Rename(qid)) = &mut self.saved_query_dialog
            && *qid == temp_id
        {
            *qid = real_id;
        }
        cx.notify();
    }

    /// Captures the current search, filter, tag selection, kind, sort and scope.
    pub(crate) fn capture_saved_query_payload(&self, cx: &Context<Self>) -> SavedQueryPayload {
        let search_text = self.search.read(cx).text();
        let tags: Vec<String> =
            self.tag_filter.iter().filter_map(|&id| self.lib.tag_by_id(id).map(|t| t.name.clone())).collect();
        let kind = match self.kind {
            KindFilter::All => "all",
            KindFilter::Photos => "photos",
            KindFilter::Videos => "videos",
            KindFilter::Books => "books",
        }
        .to_string();
        let sort = match self.sort {
            SortBy::Name => "name",
            SortBy::Date => "date",
            SortBy::Size => "size",
            SortBy::Taken => "taken",
        }
        .to_string();
        let sort_dir = self.sort_dir.map(|d| match d {
            Dir::Desc => "desc".to_string(),
            Dir::Asc => "asc".to_string(),
        });
        let scope = match &self.scope {
            Scope::All => SavedScope::All,
            Scope::Favorites => SavedScope::Favorites,
            Scope::Unfinished => SavedScope::Unfinished,
            Scope::Rated => SavedScope::Rated,
            Scope::Continue => SavedScope::Continue,
            Scope::Hidden => SavedScope::Hidden,
            Scope::Folder(p) => SavedScope::Folder(p.clone()),
        };
        SavedQueryPayload {
            version: crate::saved_query::CURRENT_VERSION,
            search_text,
            filter: self.filter.clone(),
            tags,
            tag_mode: self.tag_mode,
            kind,
            sort,
            sort_dir,
            scope,
        }
    }

    /// Saves or updates the current browse query under `raw_name`.
    pub(crate) fn save_current_query(&mut self, raw_name: &str, cx: &mut Context<Self>) -> Result<i64, &'static str> {
        let Some(name) = normalize_name(raw_name) else {
            return Err("saved_query.name-placeholder");
        };
        let payload = self.capture_saved_query_payload(cx);
        let query_json = payload.to_json();
        let now = now_secs();
        let (query, temp_id) = self.lib.upsert_saved_query_local(name.clone(), payload, now);
        if !self.private {
            self.save(Mark::SavedQueryUpsert {
                temp_id,
                name,
                query_json,
                created: query.created,
                modified: query.modified,
            });
        }
        cx.notify();
        Ok(query.id)
    }

    pub(crate) fn rename_saved_query(
        &mut self,
        id: i64,
        raw_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let Some(name) = normalize_name(raw_name) else {
            return Err("saved_query.name-placeholder");
        };
        let now = now_secs();
        if !self.lib.rename_saved_query_local(id, name.clone(), now) {
            return Err("saved_query.duplicate");
        }
        if !self.private {
            self.save(Mark::SavedQueryRename(id, name, now));
        }
        cx.notify();
        Ok(())
    }

    pub(crate) fn delete_saved_query(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.lib.delete_saved_query_local(id) {
            return;
        }
        if self.saved_query_menu.is_some_and(|(qid, _)| qid == id) {
            self.saved_query_menu = None;
        }
        if !self.private {
            self.save(Mark::SavedQueryDelete(id));
        }
        cx.notify();
    }

    /// Restores the saved query identified by `id` into the browse grid.
    pub(crate) fn apply_saved_query(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(payload) = self.lib.saved_query_by_id(id).map(|q| q.payload.clone()) else {
            return;
        };
        let target_scope = match payload.scope {
            SavedScope::All => Scope::All,
            SavedScope::Favorites => Scope::Favorites,
            SavedScope::Unfinished => Scope::Unfinished,
            SavedScope::Rated => Scope::Rated,
            SavedScope::Continue => Scope::Continue,
            SavedScope::Hidden => Scope::Hidden,
            SavedScope::Folder(p) => {
                if self.lib.holds_folder(&p) || self.lib.sources.iter().any(|s| s.path == p) {
                    self.reveal_folder(&p);
                    Scope::Folder(p)
                } else {
                    Scope::All
                }
            }
        };
        if self.scope != target_scope {
            self.scope = target_scope;
            self.subfolders = Subfolders::Included;
            self.lib.lingering.clear();
        }
        self.kind = match payload.kind.as_str() {
            "photos" => KindFilter::Photos,
            "videos" => KindFilter::Videos,
            "books" => KindFilter::Books,
            _ => KindFilter::All,
        };
        self.sort = match payload.sort.as_str() {
            "date" => SortBy::Date,
            "size" => SortBy::Size,
            "taken" => SortBy::Taken,
            _ => SortBy::Name,
        };
        self.sort_dir = match payload.sort_dir.as_deref() {
            Some("desc") => Some(Dir::Desc),
            Some("asc") => Some(Dir::Asc),
            _ => None,
        };
        self.tag_mode = payload.tag_mode;
        let mut seen = HashSet::new();
        self.tag_filter = payload
            .tags
            .iter()
            .filter_map(|name| self.lib.find_tag_by_name(name).map(|t| t.id))
            .filter(|tid| seen.insert(*tid))
            .collect();
        self.search.update(cx, |s, cx| {
            s.set_initial(&payload.search_text);
            cx.notify();
        });
        self.query = Query::new(&payload.search_text);
        self.read_prompts(cx);
        self.screen = Screen::Browse;
        self.apply_filter(payload.filter, cx);
    }
}
