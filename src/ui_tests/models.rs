//! Offline local model management: YAML import, scanning, SHA256/AutoV2
//! calculation, `model:` hash resolution, persistence, and library usage tab.

use super::*;
use crate::nsfw::NsfwState;
use crate::ui_models::ModelsTab;

fn png_with_chunk(path: &Path, w: u32, h: u32, key: &str, text: &str) {
    let mut enc = png::Encoder::new(std::fs::File::create(path).unwrap(), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.add_text_chunk(key.into(), text.into()).unwrap();
    enc.write_header().unwrap().write_image_data(&vec![100u8; (w * h * 3) as usize]).unwrap();
}

fn write_safetensors(path: &Path, meta_json: &str) -> String {
    let header = format!(r#"{{"__metadata__":{meta_json}}}"#);
    let bytes = header.as_bytes();
    let mut out = Vec::with_capacity(8 + bytes.len() + 32);
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
    out.extend_from_slice(b"rosier-model-test-tensor-payload");
    std::fs::write(path, &out).unwrap();
    crate::models::compute_sha256(path, &std::sync::atomic::AtomicBool::new(false)).unwrap().unwrap()
}

fn names(h: &mut Harness) -> Vec<String> {
    h.read(|r| {
        r.shown.iter().map(|&i| r.lib.entries[i].path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    })
}

#[gpui::test]
fn models_yaml_import_scan_sha256_hash_resolution_and_persistence(cx: &mut TestAppContext) {
    let dir = TempDir::new("models-ui");
    let src = dir.0.join("Pictures");
    let models_dir = dir.0.join("models/checkpoints");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&models_dir).unwrap();

    let model_file = models_dir.join("my_sdxl_model.safetensors");
    let sha = write_safetensors(
        &model_file,
        r#"{"modelspec.architecture":"SDXL","ss_tag_frequency":"{\"ds\":{\"fox\":4,\"snow\":2}}"}"#,
    );
    let autov2 = crate::models::autov2_of(&sha).unwrap();
    picture(&models_dir.join("my_sdxl_model.preview.png"), 32, 32, 7);

    let yaml_path = dir.0.join("extra_model_paths.yaml");
    std::fs::write(
        &yaml_path,
        format!("local:\n  base_path: {}\n  checkpoints: checkpoints\n", dir.0.join("models").display()),
    )
    .unwrap();

    // Library image records ONLY the model hash, without any Model name.
    png_with_chunk(
        &src.join("hash_only.png"),
        8,
        8,
        "parameters",
        &format!("red fox in snow\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 1, Model hash: {autov2}"),
    );

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 1).then_some(())).is_some());
    h.update(|r, cx| r.rebuild_all_metadata(cx));
    assert!(h.wait_for(|r| r.rebuilding_meta.is_none().then_some(())).is_some());

    // Before importing/hashing the local model, searching by name yields nothing.
    h.update(|r, cx| r.search.update(cx, |s, cx| s.set_text("model:my_sdxl_model", cx)));
    assert!(names(&mut h).is_empty());

    // Open models dialog, preview YAML, confirm import, and wait for scan.
    h.update(|r, cx| r.open_models_dialog(cx));
    h.update(|r, cx| r.preview_yaml_import(yaml_path, cx));
    assert!(
        h.wait_for(|r| r.models_dialog.as_ref().and_then(|d| d.yaml_import.as_ref()).is_some().then_some(())).is_some()
    );
    h.update(|r, cx| r.confirm_yaml_import(cx));
    assert!(
        h.wait_for(|r| (r.models_task.is_none() && r.lib.local_models.len() == 1).then_some(())).is_some(),
        "local model scanned and saved"
    );
    let local = h.read(|r| r.lib.local_models[0].clone());
    assert_eq!(local.filename, "my_sdxl_model");
    assert_eq!(local.base_model.as_deref(), Some("SDXL"));
    assert!(local.preview_path.is_some());
    assert_eq!(local.tags, vec!["fox", "snow"]);

    // Compute SHA256 -> unlocks `model:my_sdxl_model` resolution for hash_only.png.
    h.update(|r, cx| r.compute_all_models_sha256(cx));
    assert!(
        h.wait_for(|r| {
            (r.models_task.is_none() && r.lib.local_models[0].autov2.as_deref() == Some(autov2.as_str())).then_some(())
        })
        .is_some(),
        "SHA256 / AutoV2 persisted"
    );
    assert_eq!(names(&mut h), vec!["hash_only.png"]);

    // Restart and verify folders + cached hashes persist in SQLite.
    h.update(|r, _| r.save_session());
    let mut h = h.restart(cx);
    assert!(h.wait_for(|r| (r.lib.local_models.len() == 1).then_some(())).is_some());
    assert_eq!(h.read(|r| r.lib.local_models[0].autov2.clone()), Some(autov2));

    // Removing the model folder clears both tables.
    let fid = h.read(|r| r.lib.model_folders[0].id);
    h.update(|r, cx| r.remove_model_folder(fid, cx));
    assert!(h.read(|r| r.lib.model_folders.is_empty() && r.lib.local_models.is_empty()));
    let db_path = h.read(|r| r.db_path.clone());
    assert!(
        h.wait_for(|_| {
            let conn = crate::db::open(&db_path).ok()?;
            (crate::db::model_folders(&conn).ok()?.is_empty() && crate::db::local_models(&conn).ok()?.is_empty())
                .then_some(())
        })
        .is_some(),
        "model folder removal persisted"
    );
}

#[gpui::test]
fn models_library_usage_tab_aggregates_and_applies_to_gallery(cx: &mut TestAppContext) {
    let dir = TempDir::new("models-usage-ui");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    png_with_chunk(
        &src.join("a.png"),
        8,
        8,
        "parameters",
        "fox\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 1, Model: anime_base, Model hash: 1122334455",
    );
    png_with_chunk(
        &src.join("b.png"),
        8,
        8,
        "parameters",
        "secret\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 2, Model: nsfw_base, Model hash: 9988776655",
    );
    let comfy = r#"{"1":{"class_type":"LoraLoader","inputs":{"lora_name":"detail_v2.safetensors"}}}"#;
    png_with_chunk(&src.join("c.png"), 8, 8, "prompt", comfy);

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 3).then_some(())).is_some());
    h.update(|r, cx| r.rebuild_all_metadata(cx));
    assert!(h.wait_for(|r| r.rebuilding_meta.is_none().then_some(())).is_some());

    // Mark b.png NSFW and enable hide_nsfw.
    h.update(|r, cx| {
        let id_b = r.lib.entries[1].id;
        r.lib.set_nsfw(1, Some(NsfwState::ManualNsfw));
        let conn = crate::db::open(&r.db_path).unwrap();
        crate::db::set_nsfw(&conn, id_b, Some(NsfwState::ManualNsfw)).unwrap();
        r.toggle_hide_nsfw(cx);
    });

    // No local folders configured -> auto-switches to Library usage tab.
    h.update(|r, cx| r.open_models_dialog(cx));
    assert!(h.wait_for(|r| r.models_dialog.as_ref().is_some_and(|d| !d.loading_usage).then_some(())).is_some());
    assert_eq!(h.read(|r| r.models_dialog.as_ref().unwrap().tab), ModelsTab::Library);
    let usage = h.read(|r| r.models_dialog.as_ref().unwrap().usage.clone());
    assert_eq!(usage.len(), 2);
    assert!(!usage.iter().any(|u| u.name.as_deref() == Some("nsfw_base")));

    // Apply ComfyUI usage entry -> filters to c.png.
    let comfy_entry = usage.iter().find(|u| u.source == "ComfyUI").unwrap().clone();
    h.update(|r, cx| r.apply_usage_to_gallery(comfy_entry, cx));
    assert!(h.read(|r| r.models_dialog.is_none()));
    assert!(h.wait_for(|r| r.node_matches.is_some().then_some(())).is_some());
    assert_eq!(names(&mut h), vec!["c.png"]);

    // Apply A1111 usage entry -> filters to a.png.
    let a1111_entry = usage.iter().find(|u| u.name.as_deref() == Some("anime_base")).unwrap().clone();
    h.update(|r, cx| r.apply_usage_to_gallery(a1111_entry, cx));
    assert_eq!(names(&mut h), vec!["a.png"]);
}

#[gpui::test]
fn civitai_sync_is_opt_in_default_off_persists_in_session_and_displays_cache(cx: &mut TestAppContext) {
    assert!(!crate::prefs::Settings::default().civitai_sync);
    let dir = TempDir::new("civitai-optin");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    picture(&src.join("a.png"), 16, 16, 1);

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 1).then_some(())).is_some());

    // Default OFF: every sync entry point returns false and starts no task.
    assert!(!h.read(|r| r.settings.civitai_sync));
    assert!(!h.update(|r, cx| r.sync_all_models_civitai(false, cx)));
    assert!(!h.update(|r, cx| r.lookup_single_model_civitai(1, true, cx)));
    assert!(!h.update(|r, cx| r.lookup_hash_civitai("abcdef1234".into(), true, cx)));
    assert!(h.read(|r| r.models_task.is_none()));

    // Opt in and persist via session across restart.
    h.update(|r, _| {
        r.settings.civitai_sync = true;
        r.save_session();
    });
    let sha = "abcdef0123456789".repeat(4);
    let info = crate::models::civitai::CivitaiInfo {
        model_id: Some(77),
        version_id: Some(88),
        model_name: Some("CachedMix".into()),
        base_model: Some("SDXL".into()),
        trained_words: vec!["fox".into()],
        source_host: crate::models::civitai::FALLBACK_HOST.into(),
        tried_red: true,
        queried_hash: Some(sha.clone()),
        synced_at: 123,
        ..Default::default()
    };
    let db_path = h.read(|r| r.db_path.clone());
    {
        let conn = crate::db::open(&db_path).unwrap();
        crate::db::upsert_civitai_cache(&conn, &sha, &info).unwrap();
    }

    let mut h = h.restart(cx);
    assert!(h.wait_for(|r| r.lib.civitai_for_hash(&sha).is_some().then_some(())).is_some());
    assert!(h.read(|r| r.settings.civitai_sync));
    let cached = h.read(|r| r.lib.civitai_for_hash(&sha[..10]).cloned()).unwrap();
    assert_eq!(cached.model_name.as_deref(), Some("CachedMix"));
    assert_eq!(cached.source_host, "civitai.red");
}

#[gpui::test]
fn yaml_checkbox_selection_imports_only_checked_folders(cx: &mut TestAppContext) {
    let dir = TempDir::new("models-yaml-checkboxes");
    let src = dir.0.join("Pictures");
    let root = dir.0.join("models");
    let ckpt = root.join("checkpoints");
    let loras = root.join("loras");
    let vae = root.join("vae");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&ckpt).unwrap();
    std::fs::create_dir_all(&loras).unwrap();
    std::fs::create_dir_all(&vae).unwrap();
    picture(&src.join("a.png"), 16, 16, 1);

    let yaml_path = dir.0.join("extra_model_paths.yaml");
    std::fs::write(
        &yaml_path,
        format!(
            "comfy:\n  base_path: {}\n  checkpoints: checkpoints\n  loras: loras\n  vae: vae\n  controlnet: missing_dir\n",
            root.display()
        ),
    )
    .unwrap();

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 1).then_some(())).is_some());

    h.update(|r, cx| r.open_models_dialog(cx));
    h.update(|r, cx| r.preview_yaml_import(yaml_path, cx));
    assert!(
        h.wait_for(|r| r.models_dialog.as_ref().and_then(|d| d.yaml_import.as_ref()).is_some().then_some(())).is_some()
    );

    // Core categories (checkpoints=0, loras=1) are pre-selected; vae=2 and missing=3 are not.
    assert_eq!(
        h.read(|r| r.models_dialog.as_ref().unwrap().yaml_selected.clone()),
        std::collections::HashSet::from([0, 1])
    );

    // Missing entry (index 3) cannot be checked.
    h.update(|r, cx| r.toggle_yaml_entry(3, cx));
    assert!(!h.read(|r| r.models_dialog.as_ref().unwrap().yaml_selected.contains(&3)));

    // Select all existing -> indices 0, 1, 2.
    h.update(|r, cx| r.select_all_yaml_entries(true, cx));
    assert_eq!(
        h.read(|r| r.models_dialog.as_ref().unwrap().yaml_selected.clone()),
        std::collections::HashSet::from([0, 1, 2])
    );

    // Select none -> empty.
    h.update(|r, cx| r.select_all_yaml_entries(false, cx));
    assert!(h.read(|r| r.models_dialog.as_ref().unwrap().yaml_selected.is_empty()));

    // Check only loras (1) and vae (2), then confirm import.
    h.update(|r, cx| {
        r.toggle_yaml_entry(1, cx);
        r.toggle_yaml_entry(2, cx);
        r.confirm_yaml_import(cx);
    });
    assert!(
        h.wait_for(|r| (r.models_task.is_none() && r.lib.model_folders.len() == 2).then_some(())).is_some(),
        "only checked folders were imported"
    );
    let imported: Vec<String> = h.read(|r| r.lib.model_folders.iter().filter_map(|f| f.category.clone()).collect());
    assert_eq!(imported, vec!["loras", "vae"]);
}

#[gpui::test]
fn folders_area_collapses_when_many_folders_and_toggles_open(cx: &mut TestAppContext) {
    let dir = TempDir::new("models-folders-collapse");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    picture(&src.join("a.png"), 16, 16, 1);

    let mut folder_paths = Vec::new();
    for i in 0..6 {
        let p = dir.0.join(format!("models_{i}"));
        std::fs::create_dir_all(&p).unwrap();
        folder_paths.push((p, Some(format!("cat{i}"))));
    }

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 1).then_some(())).is_some());

    h.update(|r, cx| r.add_model_folders(folder_paths, cx));
    assert!(h.wait_for(|r| (r.models_task.is_none() && r.lib.model_folders.len() == 6).then_some(())).is_some());

    // With >4 folders, the selected folders list starts collapsed.
    h.cx.simulate_resize(gpui::size(px(1440.0), px(1100.0)));
    h.update(|r, cx| r.open_models_dialog(cx));
    h.settle();
    assert!(!h.read(|r| r.models_dialog.as_ref().unwrap().folders_open));
    assert!(crate::ui::drawn_bounds("models-folders-list").is_none());
    // Dialog itself is drawn at ~1.5x the old 860x680 cap when space permits.
    let dialog_bounds = crate::ui::drawn_bounds("models-dialog").unwrap();
    let dialog_w = f32::from(dialog_bounds.size.width);
    let dialog_h = f32::from(dialog_bounds.size.height);
    assert!(dialog_w > 1200.0, "expected widened models dialog (~1290px), got {dialog_w}");
    assert!(dialog_h > 950.0, "expected taller models dialog (~1020px), got {dialog_h}");

    // Toggling opens the folders list; toggling again collapses it.
    h.update(|r, cx| r.toggle_model_folders_open(cx));
    h.settle();
    assert!(h.read(|r| r.models_dialog.as_ref().unwrap().folders_open));
    assert!(crate::ui::drawn_bounds("models-folders-list").is_some());

    h.update(|r, cx| r.toggle_model_folders_open(cx));
    h.settle();
    assert!(!h.read(|r| r.models_dialog.as_ref().unwrap().folders_open));
    assert!(crate::ui::drawn_bounds("models-folders-list").is_none());
}

#[gpui::test]
fn civitai_img_thumbnail_decodes_and_displays_when_no_local_preview(cx: &mut TestAppContext) {
    let dir = TempDir::new("models-civitai-thumb");
    let src = dir.0.join("Pictures");
    let models_dir = dir.0.join("models");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&models_dir).unwrap();
    picture(&src.join("a.png"), 16, 16, 1);

    let model_file = models_dir.join("civitai_only.safetensors");
    let sha = write_safetensors(&model_file, r#"{"modelspec.architecture":"SDXL"}"#);

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 1).then_some(())).is_some());

    h.update(|r, cx| r.add_model_folders(vec![(models_dir, Some("checkpoints".into()))], cx));
    assert!(h.wait_for(|r| (r.models_task.is_none() && r.lib.local_models.len() == 1).then_some(())).is_some());

    h.update(|r, cx| r.compute_all_models_sha256(cx));
    assert!(
        h.wait_for(|r| (r.models_task.is_none() && r.lib.local_models[0].sha256.as_deref() == Some(sha.as_str()))
            .then_some(()))
            .is_some()
    );

    // Store a Civitai cache entry + `.img` thumbnail file (without any local `.preview.png`).
    let unique_ver = 987_654_321i64;
    let info = crate::models::civitai::CivitaiInfo {
        model_id: Some(12345),
        version_id: Some(unique_ver),
        model_name: Some("CivitaiThumbMix".into()),
        preview_url: Some("https://image.civitai.com/x/width=450/thumb.jpeg".into()),
        source_host: crate::models::civitai::FALLBACK_HOST.into(),
        tried_red: true,
        queried_hash: Some(sha.clone()),
        synced_at: 100,
        ..Default::default()
    };
    let preview_dir = Rosier::civitai_preview_dir();
    let preview_path = crate::models::civitai::preview_file(&preview_dir, &info).unwrap();
    let mut png = Vec::new();
    image::RgbImage::new(8, 8).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    assert_eq!(crate::models::civitai::store_preview(&preview_dir, &info, true, |_| Ok(png.clone())), Ok(true));

    h.update(|r, cx| {
        r.lib.civitai_cache.insert(sha.clone(), info.clone());
        r.open_models_dialog(cx);
    });

    // Wait for `.img` thumbnail to decode via content-sniffing into a RenderImage.
    assert!(
        h.wait_for(|r| {
            r.models_dialog
                .as_ref()
                .and_then(|d| d.previews.get(&preview_path))
                .is_some_and(Option::is_some)
                .then_some(())
        })
        .is_some(),
        "Civitai .img thumbnail should decode and populate dialog previews"
    );

    let _ = std::fs::remove_file(&preview_path);
}

#[gpui::test]
fn civitai_video_preview_thumbnail_displays_with_play_badge(cx: &mut TestAppContext) {
    let dir = TempDir::new("models-civitai-video-thumb");
    let src = dir.0.join("Pictures");
    let models_dir = dir.0.join("models");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&models_dir).unwrap();
    picture(&src.join("a.png"), 16, 16, 1);

    let model_file = models_dir.join("video_preview_model.safetensors");
    let sha = write_safetensors(&model_file, r#"{"modelspec.architecture":"SDXL"}"#);

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 1).then_some(())).is_some());

    h.update(|r, cx| r.add_model_folders(vec![(models_dir, Some("checkpoints".into()))], cx));
    assert!(h.wait_for(|r| (r.models_task.is_none() && r.lib.local_models.len() == 1).then_some(())).is_some());

    h.update(|r, cx| r.compute_all_models_sha256(cx));
    assert!(
        h.wait_for(|r| (r.models_task.is_none() && r.lib.local_models[0].sha256.as_deref() == Some(sha.as_str()))
            .then_some(()))
            .is_some()
    );

    let unique_ver = 987_654_322i64;
    let info = crate::models::civitai::CivitaiInfo {
        model_id: Some(12346),
        version_id: Some(unique_ver),
        model_name: Some("VideoThumbMix".into()),
        preview_url: Some("https://image.civitai.com/tok/uuid/width=450/demo.mp4".into()),
        preview_video: true,
        source_host: crate::models::civitai::PRIMARY_HOST.into(),
        queried_hash: Some(sha.clone()),
        synced_at: 100,
        ..Default::default()
    };
    let preview_dir = Rosier::civitai_preview_dir();
    let preview_path = crate::models::civitai::preview_file(&preview_dir, &info).unwrap();
    let mut png = Vec::new();
    image::RgbImage::new(8, 8).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    assert_eq!(
        crate::models::civitai::store_preview_with_extractor(
            &preview_dir,
            &info,
            true,
            |_, _| Ok(png.clone()),
            |_| Err("not needed".into()),
        ),
        Ok(true)
    );

    h.update(|r, cx| {
        r.lib.civitai_cache.insert(sha.clone(), info.clone());
        r.open_models_dialog(cx);
    });
    assert!(
        h.wait_for(|r| {
            r.models_dialog
                .as_ref()
                .and_then(|d| d.previews.get(&preview_path))
                .is_some_and(Option::is_some)
                .then_some(())
        })
        .is_some(),
        "Civitai video still thumbnail should decode"
    );
    h.settle();
    assert!(
        crate::ui::drawn_bounds("models-video-badge-0").is_some(),
        "video preview thumbnail should show play badge"
    );

    let _ = std::fs::remove_file(&preview_path);
}

#[gpui::test]
fn side_panes_and_models_dialog_scroll_with_their_scrollbars(cx: &mut TestAppContext) {
    let dir = TempDir::new("scrollbars-panes-models");
    let src = dir.0.join("Pictures");
    let models_dir = dir.0.join("models");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&models_dir).unwrap();

    // Enough subfolders to overflow the left sidebar in a short window.
    for i in 0..25 {
        let sub = src.join(format!("folder_{i:02}"));
        std::fs::create_dir_all(&sub).unwrap();
        if i == 0 {
            let long_prompt = (0..60).map(|k| format!("tag{k}")).collect::<Vec<_>>().join(", ");
            png_with_chunk(
                &sub.join("meta.png"),
                16,
                16,
                "parameters",
                &format!(
                    "{long_prompt}\nNegative prompt: {long_prompt}\nSteps: 28, Sampler: Euler a, CFG scale: 7, Seed: 42, Model: test_model"
                ),
            );
        } else {
            picture(&sub.join("p.png"), 16, 16, i as u8);
        }
    }
    // Enough models to overflow the Models dialog list.
    for i in 0..25 {
        write_safetensors(
            &models_dir.join(format!("model_{i:02}.safetensors")),
            r#"{"modelspec.architecture":"SDXL"}"#,
        );
    }

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 25).then_some(())).is_some());
    h.update(|r, cx| r.rebuild_all_metadata(cx));
    assert!(h.wait_for(|r| r.rebuilding_meta.is_none().then_some(())).is_some());

    // Resize short enough that both sidebar and inspector overflow vertically.
    h.cx.simulate_resize(gpui::size(px(1200.0), px(360.0)));
    h.update(|r, cx| {
        r.sidebar_visible = true;
        r.inspector_visible = true;
        // Expand source tree so subfolders fill the sidebar.
        if let Some(src_path) = r.lib.sources.first().map(|s| s.path.clone()) {
            r.open_folders.insert(src_path);
        }
        // Select meta.png so the right inspector shows rich metadata.
        if let Some(pos) = r.shown.iter().position(|&i| r.lib.entries[i].path.ends_with("meta.png")) {
            r.select(r.shown[pos]);
        }
        cx.notify();
    });
    h.settle();

    // 1. Left pane (sidebar) scrollbar drags down and scrolls.
    let side_max = h.read(|r| f32::from(r.sidebar_scroll.max_offset().y));
    assert!(side_max > 50.0, "expected overflowing sidebar, got max_offset={side_max}");
    let side_track = crate::ui::drawn_bounds("sidebar-scrollbar").expect("sidebar-scrollbar drawn");
    h.cx.simulate_click(gpui::point(side_track.center().x, side_track.bottom() - px(4.0)), Modifiers::none());
    h.settle();
    assert!(h.read(|r| -f32::from(r.sidebar_scroll.offset().y)) > 0.0, "sidebar should scroll on track click");

    // 2. Right pane (inspector) scrollbar clicks and scrolls.
    let insp_max = h.read(|r| f32::from(r.inspector_scroll.max_offset().y));
    assert!(insp_max > 50.0, "expected overflowing inspector, got max_offset={insp_max}");
    let insp_track = crate::ui::drawn_bounds("inspector-scrollbar").expect("inspector-scrollbar drawn");
    h.cx.simulate_click(gpui::point(insp_track.center().x, insp_track.bottom() - px(4.0)), Modifiers::none());
    h.settle();
    assert!(h.read(|r| -f32::from(r.inspector_scroll.offset().y)) > 0.0, "inspector should scroll on track click");

    // 3. Models dialog scrollbar clicks and scrolls.
    h.update(|r, cx| r.add_model_folders(vec![(models_dir, Some("checkpoints".into()))], cx));
    assert!(h.wait_for(|r| (r.models_task.is_none() && r.lib.local_models.len() == 25).then_some(())).is_some());
    h.update(|r, cx| r.open_models_dialog(cx));
    h.settle();

    let mod_max = h.read(|r| f32::from(r.models_dialog.as_ref().unwrap().scroll.max_offset().y));
    assert!(mod_max > 50.0, "expected overflowing models list, got max_offset={mod_max}");
    let mod_track = crate::ui::drawn_bounds("models-scrollbar").expect("models-scrollbar drawn");
    h.cx.simulate_click(gpui::point(mod_track.center().x, mod_track.bottom() - px(4.0)), Modifiers::none());
    h.settle();
    assert!(
        h.read(|r| -f32::from(r.models_dialog.as_ref().unwrap().scroll.offset().y)) > 0.0,
        "models list should scroll on track click"
    );
}
