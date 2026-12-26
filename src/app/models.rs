//! Offline local model management actions: folders, YAML import, scanning,
//! streaming SHA256 calculation, local preview decoding, and gallery jumps.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui::{Context, PathPromptOptions, RenderImage};

use super::{Rosier, Screen};
use crate::db;
use crate::i18n::{t, tf};
use crate::models::{self, LibraryModelUsage, LocalModel};
use crate::query::{NodeCmp, NodeOp, NodeRule, Query, SearchFilter};
use crate::render_images::drop_images;
use crate::ui_models::{ModelTaskProgress, ModelsTab};

const MAX_MODEL_PREVIEWS: usize = 150;
const PREVIEW_MAX_SIDE: u32 = 160;

/// Resolved preview image for a model row in the Models dialog.
#[derive(Clone, Debug)]
pub(crate) struct ModelPreview {
    pub path: PathBuf,
    pub blur: bool,
    pub is_video: bool,
}

/// Where the thumbnails fetched from Civitai are kept.
fn civitai_preview_dir() -> PathBuf {
    crate::dirs::cache_root().join("civitai-previews")
}

impl Rosier {
    #[cfg(test)]
    pub(crate) fn civitai_preview_dir() -> PathBuf {
        civitai_preview_dir()
    }
    pub(crate) fn add_model_folder_prompt(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some(t("models.add-folder").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && !paths.is_empty()
            {
                let entries: Vec<(PathBuf, Option<String>)> = paths.into_iter().map(|p| (p, None)).collect();
                let _ = this.update(cx, |this, cx| this.add_model_folders(entries, cx));
            }
        })
        .detach();
    }

    pub(crate) fn import_yaml_prompt(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("models.import-yaml").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.preview_yaml_import(path, cx));
            }
        })
        .detach();
    }

    pub(crate) fn preview_yaml_import(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let target = path.clone();
        cx.spawn(async move |this, cx| {
            let parsed = cx.background_executor().spawn(async move { models::yaml::parse_file(&target) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(d) = &mut this.models_dialog {
                    let result = parsed.map_err(|e| format!("{e:#}"));
                    // Pre-select core existing model categories (matching DiffusionDeck),
                    // falling back to all existing entries if none are core categories.
                    d.yaml_selected = match &result {
                        Ok(entries) => {
                            let core: HashSet<usize> = entries
                                .iter()
                                .enumerate()
                                .filter(|(_, e)| e.exists && models::yaml::is_core_category(&e.category))
                                .map(|(i, _)| i)
                                .collect();
                            if core.is_empty() {
                                entries.iter().enumerate().filter(|(_, e)| e.exists).map(|(i, _)| i).collect()
                            } else {
                                core
                            }
                        }
                        Err(_) => HashSet::new(),
                    };
                    d.yaml_import = Some((path, result));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn confirm_yaml_import(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.models_dialog else { return };
        let Some((_, Ok(entries))) = d.yaml_import.take() else { return };
        let selected = std::mem::take(&mut d.yaml_selected);
        let existing: Vec<(PathBuf, Option<String>)> = entries
            .into_iter()
            .enumerate()
            .filter(|(i, e)| e.exists && selected.contains(i))
            .map(|(_, e)| (e.path, Some(e.category)))
            .collect();
        if !existing.is_empty() {
            self.add_model_folders(existing, cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn cancel_yaml_import(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.models_dialog {
            d.yaml_import = None;
            d.yaml_selected.clear();
            cx.notify();
        }
    }

    /// Checks or unchecks entry `index` of the YAML being imported. A folder
    /// that is missing cannot be checked.
    pub(crate) fn toggle_yaml_entry(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(d) = &mut self.models_dialog else { return };
        let Some((_, Ok(entries))) = &d.yaml_import else { return };
        if !entries.get(index).is_some_and(|e| e.exists) {
            return;
        }
        if !d.yaml_selected.remove(&index) {
            d.yaml_selected.insert(index);
        }
        cx.notify();
    }

    /// Checks every folder of the YAML that exists, or none.
    pub(crate) fn select_all_yaml_entries(&mut self, all: bool, cx: &mut Context<Self>) {
        let Some(d) = &mut self.models_dialog else { return };
        let Some((_, Ok(entries))) = &d.yaml_import else { return };
        d.yaml_selected = if all {
            entries.iter().enumerate().filter(|(_, e)| e.exists).map(|(i, _)| i).collect()
        } else {
            HashSet::new()
        };
        cx.notify();
    }

    /// Checks only existing core model folders (checkpoints, diffusion_models, unet, loras).
    pub(crate) fn select_core_yaml_entries(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.models_dialog else { return };
        let Some((_, Ok(entries))) = &d.yaml_import else { return };
        d.yaml_selected = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.exists && models::yaml::is_core_category(&e.category))
            .map(|(i, _)| i)
            .collect();
        cx.notify();
    }

    /// Opens or closes the list of the chosen model folders.
    pub(crate) fn toggle_model_folders_open(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.models_dialog {
            d.folders_open = !d.folders_open;
            cx.notify();
        }
    }

    pub(crate) fn add_model_folders(&mut self, entries: Vec<(PathBuf, Option<String>)>, cx: &mut Context<Self>) {
        if entries.is_empty() {
            return;
        }
        self.lib.models_touched = true;
        let db_path = self.db_path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let conn = db::open(&db_path)?;
                    for (path, cat) in entries {
                        db::add_model_folder(&conn, &path, cat.as_deref())?;
                    }
                    let folders = db::model_folders(&conn)?;
                    let locals = db::local_models(&conn)?;
                    Ok::<_, anyhow::Error>((folders, locals))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok((folders, locals)) => {
                        this.lib.model_folders = folders;
                        this.lib.local_models = locals;
                        this.lib.models_touched = false;
                        this.scan_model_folders(false, cx);
                    }
                    Err(e) => {
                        log::warn!("adding model folders failed: {e:#}");
                        this.lib.models_touched = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn remove_model_folder(&mut self, folder_id: i64, cx: &mut Context<Self>) {
        self.lib.model_folders.retain(|f| f.id != folder_id);
        self.lib.local_models.retain(|m| m.folder_id != folder_id);
        self.lib.models_touched = true;
        self.recompute_shown();
        let db_path = self.db_path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let conn = db::open(&db_path)?;
                    db::remove_model_folder(&conn, folder_id)
                })
                .await;
            if let Err(e) = res {
                log::warn!("removing model folder #{folder_id} failed: {e:#}");
            }
            let _ = this.update(cx, |this, cx| {
                this.lib.models_touched = false;
                if this.models_dialog.is_some() {
                    this.refresh_library_model_usage(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cancel_models_task(&mut self, cx: &mut Context<Self>) {
        self.models_cancel.store(true, Ordering::Relaxed);
        cx.notify();
    }

    pub(crate) fn scan_model_folders(&mut self, compute_sha256: bool, cx: &mut Context<Self>) {
        if self.models_task.is_some() || self.lib.model_folders.is_empty() {
            return;
        }
        self.models_cancel.store(false, Ordering::Relaxed);
        let folders = self.lib.model_folders.clone();
        let total_folders = folders.len();
        self.models_task = Some(ModelTaskProgress {
            processed: 0,
            total: total_folders,
            message: tf("models.task-scanning", &[("done", "0".to_string()), ("total", total_folders.to_string())]),
        });
        let cancel = self.models_cancel.clone();
        let db_path = self.db_path.clone();
        let existing_by_path: HashMap<PathBuf, LocalModel> =
            self.lib.local_models.iter().cloned().map(|m| (m.path.clone(), m)).collect();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let conn = db::open(&db_path)?;
                    for folder in &folders {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let mut scanned = models::scan_folder(folder, &existing_by_path, &cancel);
                        if compute_sha256 {
                            for m in &mut scanned {
                                if cancel.load(Ordering::Relaxed) {
                                    break;
                                }
                                if m.sha256.is_none()
                                    && let Ok(Some(sha)) = models::compute_sha256(&m.path, &cancel)
                                {
                                    m.autov2 = models::autov2_of(&sha);
                                    m.sha256 = Some(sha);
                                }
                            }
                        }
                        if !cancel.load(Ordering::Relaxed) {
                            db::replace_folder_models(&conn, folder.id, &scanned)?;
                        }
                    }
                    db::local_models(&conn)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.models_task = None;
                match res {
                    Ok(locals) => {
                        this.lib.local_models = locals;
                        this.recompute_shown();
                        this.load_model_previews(cx);
                    }
                    Err(e) => log::warn!("model folder scan failed: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn compute_all_models_sha256(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<LocalModel> =
            self.lib.local_models.iter().filter(|m| m.sha256.is_none() && m.path.is_file()).cloned().collect();
        self.start_sha256_task(targets, cx);
    }

    pub(crate) fn compute_single_model_sha256(&mut self, model_id: i64, cx: &mut Context<Self>) {
        let targets: Vec<LocalModel> =
            self.lib.local_models.iter().filter(|m| m.id == model_id && m.path.is_file()).cloned().collect();
        self.start_sha256_task(targets, cx);
    }

    fn start_sha256_task(&mut self, targets: Vec<LocalModel>, cx: &mut Context<Self>) {
        if self.models_task.is_some() || targets.is_empty() {
            return;
        }
        self.models_cancel.store(false, Ordering::Relaxed);
        let total = targets.len();
        self.models_task = Some(ModelTaskProgress {
            processed: 0,
            total,
            message: tf(
                "models.task-hashing",
                &[("done", "0".to_string()), ("total", total.to_string()), ("name", targets[0].filename.clone())],
            ),
        });
        let cancel = self.models_cancel.clone();
        let db_path = self.db_path.clone();
        let hashed: HashSet<i64> = targets.iter().map(|m| m.id).collect();
        cx.spawn(async move |this, cx| {
            for (idx, m) in targets.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let name = m.filename.clone();
                let _ = this.update(cx, |this, cx| {
                    this.models_task = Some(ModelTaskProgress {
                        processed: idx,
                        total,
                        message: tf(
                            "models.task-hashing",
                            &[("done", idx.to_string()), ("total", total.to_string()), ("name", name)],
                        ),
                    });
                    cx.notify();
                });
                let cancel_one = cancel.clone();
                let db_one = db_path.clone();
                let step: anyhow::Result<Option<Vec<LocalModel>>> = cx
                    .background_executor()
                    .spawn(async move {
                        match models::compute_sha256(&m.path, &cancel_one) {
                            Ok(Some(sha)) => {
                                let av2 = models::autov2_of(&sha).unwrap_or_default();
                                let conn = db::open(&db_one)?;
                                db::update_local_model_sha256(&conn, m.id, &sha, &av2)?;
                                Ok(Some(db::local_models(&conn)?))
                            }
                            Ok(None) => Ok(None),
                            Err(e) => {
                                log::warn!("SHA256 failed for {}: {e:#}", m.path.display());
                                Ok(None)
                            }
                        }
                    })
                    .await;
                match step {
                    Ok(Some(locals)) => {
                        let _ = this.update(cx, |this, cx| {
                            this.lib.local_models = locals;
                            this.recompute_shown();
                            cx.notify();
                        });
                    }
                    Ok(None) => {}
                    Err(e) => log::warn!("updating model SHA256 failed: {e:#}"),
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.models_task = None;
                this.load_model_previews(cx);
                // With Civitai switched on, what was hashed is looked up and
                // its thumbnail fetched next.
                if this.settings.civitai_sync && !this.models_cancel.load(Ordering::Relaxed) {
                    this.sync_models_civitai(Some(&hashed), false, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn refresh_library_model_usage(&mut self, cx: &mut Context<Self>) {
        self.models_usage_seq += 1;
        let seq = self.models_usage_seq;
        let db_path = self.db_path.clone();
        let hide_nsfw = self.settings.hide_nsfw;
        let excluded = self.lib.excluded.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let conn = db::open(&db_path)?;
                    db::library_model_usage_filtered(&conn, hide_nsfw, &excluded)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.models_usage_seq != seq {
                    return;
                }
                let no_folders = this.lib.model_folders.is_empty();
                if let Some(d) = &mut this.models_dialog {
                    match res {
                        Ok(usage) => {
                            if !d.auto_switched && no_folders && !usage.is_empty() {
                                d.tab = ModelsTab::Library;
                            }
                            d.auto_switched = true;
                            d.usage = usage;
                        }
                        Err(e) => {
                            log::warn!("library model usage failed: {e:#}");
                            d.usage.clear();
                        }
                    }
                    d.loading_usage = false;
                    this.load_model_previews(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The picture that stands for `m` in the list, and whether it should be
    /// blurred: the local preview beside the model file takes precedence over
    /// the thumbnail kept from Civitai.
    pub(crate) fn model_preview_source(&self, m: &LocalModel) -> Option<ModelPreview> {
        if let Some(local) = &m.preview_path {
            return Some(ModelPreview { path: local.clone(), blur: self.settings.blur_thumbs, is_video: false });
        }
        let info = self.lib.civitai_for_model(m)?;
        self.civitai_preview_source(info)
    }

    /// The cached Civitai thumbnail for `info`, and whether it should be blurred.
    pub(crate) fn civitai_preview_source(&self, info: &models::civitai::CivitaiInfo) -> Option<ModelPreview> {
        if !models::civitai::wants_preview(info, !self.settings.hide_nsfw) {
            return None;
        }
        let path = models::civitai::cached_preview(&civitai_preview_dir(), info)?;
        let blur = self.settings.blur_thumbs || (self.settings.blur_nsfw && info.preview_nsfw);
        Some(ModelPreview { path, blur, is_video: info.preview_video })
    }

    /// The picture for a library usage row, checking a matched local model
    /// first, then any cached Civitai preview for its hash.
    pub(crate) fn usage_preview_source(
        &self,
        usage: &LibraryModelUsage,
        local: Option<&LocalModel>,
    ) -> Option<ModelPreview> {
        if let Some(lm) = local
            && let Some(src) = self.model_preview_source(lm)
        {
            return Some(src);
        }
        let hash = usage.hash.as_deref()?;
        let info = self.lib.civitai_for_hash(hash)?;
        self.civitai_preview_source(info)
    }

    pub(crate) fn load_model_previews(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &self.models_dialog else { return };
        let mut seen = HashSet::new();
        let mut sources: Vec<(PathBuf, bool)> = Vec::new();
        for m in &self.lib.local_models {
            if sources.len() >= MAX_MODEL_PREVIEWS {
                break;
            }
            if let Some(src) = self.model_preview_source(m)
                && !d.previews.contains_key(&src.path)
                && seen.insert(src.path.clone())
            {
                sources.push((src.path, src.blur));
            }
        }
        for u in &d.usage {
            if sources.len() >= MAX_MODEL_PREVIEWS {
                break;
            }
            let local = models::match_local_for_usage(u, &self.lib.local_models);
            if let Some(src) = self.usage_preview_source(u, local)
                && !d.previews.contains_key(&src.path)
                && seen.insert(src.path.clone())
            {
                sources.push((src.path, src.blur));
            }
        }
        if sources.is_empty() {
            return;
        }
        let blur_side = (self.settings.blur_px() / 4).clamp(10, 28);
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    let mut out: Vec<(PathBuf, Option<Arc<RenderImage>>)> = Vec::with_capacity(sources.len());
                    for (p, blur) in sources {
                        // Guess format from content so extensionless / `.img` Civitai previews decode.
                        let img = image::ImageReader::open(&p)
                            .ok()
                            .and_then(|r| r.with_guessed_format().ok())
                            .and_then(|r| r.decode().ok())
                            .and_then(|im| {
                                let thumb = im.thumbnail(PREVIEW_MAX_SIDE, PREVIEW_MAX_SIDE);
                                let mut rgba = thumb.to_rgba8();
                                for px in rgba.as_chunks_mut::<4>().0 {
                                    px.swap(0, 2);
                                }
                                let (w, h) = (rgba.width(), rgba.height());
                                let rgba = if blur {
                                    let bgra = crate::pixels::Bgra { width: w, height: h, pixels: rgba.into_raw() };
                                    let soft = crate::glass::blurred(&bgra, blur_side, (w, h));
                                    image::RgbaImage::from_raw(soft.width, soft.height, soft.pixels)?
                                } else {
                                    rgba
                                };
                                Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
                            });
                        out.push((p, img));
                    }
                    out
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let mut unused = Vec::new();
                if let Some(d) = &mut this.models_dialog {
                    for (p, img) in decoded {
                        d.previews.insert(p, img);
                    }
                } else {
                    for (_, img) in decoded {
                        if let Some(im) = img {
                            unused.push(im);
                        }
                    }
                }
                if !unused.is_empty() {
                    drop_images(unused, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn apply_local_model_to_gallery(&mut self, model_id: i64, cx: &mut Context<Self>) {
        let Some(model) = self.lib.local_models.iter().find(|m| m.id == model_id).cloned() else {
            return;
        };
        let filter = if !model.filename.is_empty() {
            SearchFilter { model: model.filename, ..Default::default() }
        } else if let Some(hash) = model.autov2.or(model.legacy_hash) {
            SearchFilter { model_hash: hash, ..Default::default() }
        } else {
            return;
        };
        self.close_models_dialog(cx);
        self.search.update(cx, |s, cx| {
            s.set_initial("");
            cx.notify();
        });
        self.query = Query::default();
        self.screen = Screen::Browse;
        self.apply_filter(filter, cx);
    }

    pub(crate) fn apply_usage_to_gallery(&mut self, usage: LibraryModelUsage, cx: &mut Context<Self>) {
        let filter = if usage.source == "ComfyUI"
            && let Some(name) = usage.name
        {
            SearchFilter {
                node_rules: vec![NodeRule {
                    active: true,
                    op: NodeOp::And,
                    node: String::new(),
                    property: String::new(),
                    cmp: NodeCmp::Equals,
                    value: name,
                }],
                ..Default::default()
            }
        } else if let Some(hash) = usage.hash {
            SearchFilter { model_hash: hash, ..Default::default() }
        } else if let Some(name) = usage.name {
            SearchFilter { model: name, ..Default::default() }
        } else {
            return;
        };
        self.close_models_dialog(cx);
        self.search.update(cx, |s, cx| {
            s.set_initial("");
            cx.notify();
        });
        self.query = Query::default();
        self.screen = Screen::Browse;
        self.apply_filter(filter, cx);
    }

    // ---- Opt-in Civitai sync (Phase 6b) ----

    /// The models to look up on Civitai, and whether each needs the lookup or
    /// only its thumbnail. `only` limits it to those ids; `force` looks all of
    /// them up again.
    fn civitai_targets(&self, only: Option<&HashSet<i64>>, force: bool) -> Vec<CivitaiTarget> {
        let allow_nsfw = !self.settings.hide_nsfw;
        let dir = civitai_preview_dir();
        self.lib
            .local_models
            .iter()
            .filter(|m| m.path.is_file() && only.is_none_or(|ids| ids.contains(&m.id)))
            .filter_map(|m| {
                let cached = self.lib.civitai_for_model(m).cloned();
                let h = m.sha256.as_deref().or(m.autov2.as_deref()).unwrap_or_default();
                let lookup = force || cached.as_ref().is_none_or(|info| info.needs_retry(h));
                let thumbnail = m.preview_path.is_none()
                    && cached.as_ref().is_some_and(|info| {
                        models::civitai::wants_preview(info, allow_nsfw)
                            && models::civitai::cached_preview(&dir, info).is_none()
                    });
                (lookup || thumbnail).then(|| CivitaiTarget { model: m.clone(), cached, lookup })
            })
            .collect()
    }

    /// Syncs all local models needing Civitai metadata or a thumbnail. Returns
    /// `false` immediately when `civitai_sync` is disabled or another model
    /// task is running.
    pub(crate) fn sync_all_models_civitai(&mut self, force_refresh: bool, cx: &mut Context<Self>) -> bool {
        self.sync_models_civitai(None, force_refresh, cx)
    }

    pub(crate) fn sync_models_civitai(
        &mut self,
        only: Option<&HashSet<i64>>,
        force_refresh: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.settings.civitai_sync || self.models_task.is_some() {
            return false;
        }
        let targets = self.civitai_targets(only, force_refresh);
        if targets.is_empty() {
            return false;
        }
        self.start_civitai_models_task(targets, cx);
        true
    }

    /// Queries Civitai for one local model by id (opt-in guarded).
    pub(crate) fn lookup_single_model_civitai(
        &mut self,
        model_id: i64,
        _force_refresh: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sync_models_civitai(Some(&HashSet::from([model_id])), true, cx)
    }

    /// Queries Civitai for a raw model hash from the library usage tab (opt-in guarded).
    pub(crate) fn lookup_hash_civitai(
        &mut self,
        raw_hash: String,
        _force_refresh: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let norm = raw_hash.trim().to_ascii_lowercase();
        if !self.settings.civitai_sync || self.models_task.is_some() || norm.is_empty() {
            return false;
        }
        self.models_cancel.store(false, Ordering::Relaxed);
        self.models_task = Some(ModelTaskProgress {
            processed: 0,
            total: 1,
            message: tf(
                "models.task-civitai",
                &[("done", "0".to_string()), ("total", "1".to_string()), ("name", norm.clone())],
            ),
        });
        let db_path = self.db_path.clone();
        let api_key = models::civitai::read_api_key(&db_path);
        let allow_nsfw = !self.settings.hide_nsfw;
        let previews = civitai_preview_dir();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let conn = db::open(&db_path)?;
                    let now = super::now_secs();
                    let key = (!api_key.is_empty()).then_some(api_key.as_str());
                    if let Ok(info) = models::civitai::lookup_by_hash(&norm, key, now) {
                        db::upsert_civitai_cache(&conn, &norm, &info)?;
                        if let Err(err) = models::civitai::download_preview(&previews, &info, allow_nsfw) {
                            log::warn!("Civitai thumbnail failed for {norm}: {err}");
                        }
                    }
                    db::civitai_cache(&conn)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.models_task = None;
                match res {
                    Ok(cache) => {
                        this.lib.civitai_cache = cache;
                        this.load_model_previews(cx);
                    }
                    Err(e) => log::warn!("Civitai hash lookup failed: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }

    fn start_civitai_models_task(&mut self, targets: Vec<CivitaiTarget>, cx: &mut Context<Self>) {
        self.models_cancel.store(false, Ordering::Relaxed);
        let total = targets.len();
        self.models_task = Some(ModelTaskProgress {
            processed: 0,
            total,
            message: tf(
                "models.task-civitai",
                &[("done", "0".to_string()), ("total", total.to_string()), ("name", targets[0].model.filename.clone())],
            ),
        });
        let cancel = self.models_cancel.clone();
        let db_path = self.db_path.clone();
        let api_key = models::civitai::read_api_key(&db_path);
        let allow_nsfw = !self.settings.hide_nsfw;
        let previews = civitai_preview_dir();
        cx.spawn(async move |this, cx| {
            for (idx, target) in targets.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let name = target.model.filename.clone();
                let _ = this.update(cx, |this, cx| {
                    this.models_task = Some(ModelTaskProgress {
                        processed: idx,
                        total,
                        message: tf(
                            "models.task-civitai",
                            &[("done", idx.to_string()), ("total", total.to_string()), ("name", name)],
                        ),
                    });
                    cx.notify();
                });
                let cancel_one = cancel.clone();
                let db_one = db_path.clone();
                let key_one = api_key.clone();
                let previews_one = previews.clone();
                let is_last = idx + 1 >= total;
                let step = cx
                    .background_executor()
                    .spawn(async move {
                        let conn = db::open(&db_one)?;
                        let key = (!key_one.is_empty()).then_some(key_one.as_str());
                        let m = &target.model;
                        let mut info = target.cached.clone();
                        let mut did_network = false;
                        if target.lookup {
                            let mut sha = m.sha256.clone();
                            if sha.is_none()
                                && let Ok(Some(computed)) = models::compute_sha256(&m.path, &cancel_one)
                            {
                                let av2 = models::autov2_of(&computed).unwrap_or_default();
                                let _ = db::update_local_model_sha256(&conn, m.id, &computed, &av2);
                                sha = Some(computed);
                            }
                            if let Some(hash) = sha.or_else(|| m.autov2.clone()).or_else(|| m.legacy_hash.clone()) {
                                let now = super::now_secs();
                                did_network = true;
                                match models::civitai::lookup_by_hash(&hash, key, now) {
                                    Ok(found) => {
                                        let _ = db::upsert_civitai_cache(&conn, &hash, &found);
                                        info = Some(found);
                                    }
                                    Err(err) => log::warn!("Civitai lookup failed for {}: {err}", m.filename),
                                }
                            }
                        }
                        if m.preview_path.is_none()
                            && let Some(info) = &info
                            && !cancel_one.load(Ordering::Relaxed)
                        {
                            did_network = true;
                            if let Err(err) = models::civitai::download_preview(&previews_one, info, allow_nsfw) {
                                log::warn!("Civitai thumbnail failed for {}: {err}", m.filename);
                            }
                        }
                        if did_network && !is_last && !cancel_one.load(Ordering::Relaxed) {
                            std::thread::sleep(std::time::Duration::from_millis(350));
                        }
                        Ok::<_, anyhow::Error>((db::local_models(&conn)?, db::civitai_cache(&conn)?))
                    })
                    .await;
                match step {
                    Ok((locals, cache)) => {
                        let _ = this.update(cx, |this, cx| {
                            this.lib.local_models = locals;
                            this.lib.civitai_cache = cache;
                            this.recompute_shown();
                            this.load_model_previews(cx);
                            cx.notify();
                        });
                    }
                    Err(e) => log::warn!("Civitai sync failed: {e:#}"),
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.models_task = None;
                this.load_model_previews(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// A local model to look up on Civitai.
struct CivitaiTarget {
    model: LocalModel,
    /// What the cache holds of it.
    cached: Option<models::civitai::CivitaiInfo>,
    /// Whether to ask Civitai, or only fetch the thumbnail of what is cached.
    lookup: bool,
}
