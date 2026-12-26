//! Saved queries (save, apply, rename, duplicate check, delete, persistence)
//! and Prompt aggregation & Levenshtein similarity view.

use super::*;
use crate::library::{Dir, KindFilter, SortBy};
use crate::nsfw::NsfwState;
use crate::prompts::PromptSource;
use crate::query::{NodeCmp, NodeOp, NodeRule, SearchFilter};
use crate::tags::TagMode;

fn png_with_chunk(path: &Path, w: u32, h: u32, key: &str, text: &str) {
    let mut enc = png::Encoder::new(std::fs::File::create(path).unwrap(), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.add_text_chunk(key.into(), text.into()).unwrap();
    enc.write_header().unwrap().write_image_data(&vec![100u8; (w * h * 3) as usize]).unwrap();
}

fn names(h: &mut Harness) -> Vec<String> {
    h.read(|r| {
        r.shown.iter().map(|&i| r.lib.entries[i].path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    })
}

#[gpui::test]
fn saved_query_save_apply_rename_delete_and_persist(cx: &mut TestAppContext) {
    let dir = TempDir::new("saved-query-ui");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    let g1 = r#"{"3":{"class_type":"KSampler","inputs":{"steps":25,"sampler_name":"euler","model":["4",0]}},"4":{"class_type":"CheckpointLoaderSimple","inputs":{"ckpt_name":"base.safetensors"}}}"#;
    let g2 = r#"{"3":{"class_type":"KSampler","inputs":{"steps":40,"sampler_name":"dpmpp_2m","model":["4",0]}},"4":{"class_type":"CheckpointLoaderSimple","inputs":{"ckpt_name":"base.safetensors"}}}"#;
    png_with_chunk(&src.join("a.png"), 8, 8, "prompt", g1);
    png_with_chunk(&src.join("b.png"), 8, 8, "prompt", g2);
    png_with_chunk(
        &src.join("c.png"),
        8,
        8,
        "parameters",
        "red fox in snow\nNegative prompt: blurry\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 1",
    );

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 3).then_some(())).is_some());
    h.update(|r, cx| r.rebuild_all_metadata(cx));
    assert!(h.wait_for(|r| r.rebuilding_meta.is_none().then_some(())).is_some());

    // Set up tags, search text, structured filter with a ComfyUI node rule,
    // sort, kind, and tag mode.
    h.update(|r, cx| {
        let tid = r.create_or_attach_tag("pick", &[1], cx).unwrap();
        r.toggle_tag_filter(tid, cx);
        r.toggle_tag_mode(cx);
        r.kind = KindFilter::Photos;
        r.sort = SortBy::Date;
        r.sort_dir = Some(Dir::Desc);
        r.search.update(cx, |s, cx| s.set_text("b.png", cx));
        let filter = SearchFilter {
            node_rules: vec![NodeRule {
                active: true,
                op: NodeOp::And,
                node: "KSampler".into(),
                property: "steps".into(),
                cmp: NodeCmp::Equals,
                value: "40".into(),
            }],
            ..Default::default()
        };
        r.apply_filter(filter, cx);
    });
    assert!(h.wait_for(|r| r.node_matches.is_some().then_some(())).is_some());
    assert_eq!(names(&mut h), vec!["b.png"]);

    // Save query and create a second one for duplicate rename check.
    h.update(|r, cx| {
        r.save_current_query("My Preset", cx).unwrap();
        r.save_current_query("Other", cx).unwrap();
    });
    assert_eq!(h.read(|r| r.lib.saved_queries.len()), 2);

    // Wait for SQLite flush.
    let db_path = h.read(|r| r.db_path.clone());
    assert!(
        h.wait_for(|_| {
            let conn = crate::db::open(&db_path).ok()?;
            let qs = crate::db::saved_queries(&conn).ok()?;
            (qs.len() == 2).then_some(())
        })
        .is_some(),
        "saved queries persisted in SQLite"
    );

    // Clear all active state.
    h.update(|r, cx| {
        r.search.update(cx, |s, cx| s.set_text("", cx));
        r.clear_tag_filter(cx);
        r.tag_mode = TagMode::And;
        r.kind = KindFilter::All;
        r.sort = SortBy::Name;
        r.sort_dir = None;
        r.clear_all_filters(cx);
    });
    assert_eq!(names(&mut h), vec!["a.png", "b.png", "c.png"]);

    // Apply saved query and verify full state restoration.
    let qid = h.read(|r| r.lib.find_saved_query_by_name("My Preset").unwrap().id);
    h.update(|r, cx| r.apply_saved_query(qid, cx));
    assert!(h.wait_for(|r| r.node_matches.is_some().then_some(())).is_some());
    assert_eq!(h.update(|r, cx| r.search.read(cx).text()), "b.png");
    assert_eq!(h.read(|r| r.tag_mode), TagMode::Or);
    assert_eq!(h.read(|r| r.tag_filter.len()), 1);
    assert_eq!(h.read(|r| r.kind), KindFilter::Photos);
    assert_eq!(h.read(|r| (r.sort, r.sort_dir)), (SortBy::Date, Some(Dir::Desc)));
    assert_eq!(names(&mut h), vec!["b.png"]);

    // Duplicate rename is rejected; valid rename succeeds.
    let dup = h.update(|r, cx| r.rename_saved_query(qid, "other", cx));
    assert_eq!(dup, Err("saved_query.duplicate"));
    let ok = h.update(|r, cx| r.rename_saved_query(qid, "Renamed Preset", cx));
    assert_eq!(ok, Ok(()));
    assert!(
        h.wait_for(|_| {
            let conn = crate::db::open(&db_path).ok()?;
            let qs = crate::db::saved_queries(&conn).ok()?;
            qs.iter().any(|q| q.name == "Renamed Preset").then_some(())
        })
        .is_some(),
        "renamed saved query persisted"
    );

    // Restart and confirm persistence.
    h.update(|r, _| r.save_session());
    let mut h = h.restart(cx);
    assert!(h.wait_for(|r| (r.lib.saved_queries.len() == 2).then_some(())).is_some());
    let renamed_id = h.read(|r| r.lib.find_saved_query_by_name("Renamed Preset").unwrap().id);
    h.update(|r, cx| r.apply_saved_query(renamed_id, cx));
    assert!(h.wait_for(|r| r.node_matches.is_some().then_some(())).is_some());
    assert_eq!(names(&mut h), vec!["b.png"]);

    // Delete saved query and verify removal.
    h.update(|r, cx| r.delete_saved_query(renamed_id, cx));
    assert_eq!(h.read(|r| r.lib.saved_queries.len()), 1);
    assert!(
        h.wait_for(|_| {
            let conn = crate::db::open(&db_path).ok()?;
            let qs = crate::db::saved_queries(&conn).ok()?;
            (qs.len() == 1 && qs[0].name == "Other").then_some(())
        })
        .is_some(),
        "deleted saved query removed from SQLite"
    );
}

#[gpui::test]
fn prompts_view_aggregates_positive_negative_comfy_similarity_and_applies_to_gallery(cx: &mut TestAppContext) {
    let dir = TempDir::new("prompts-ui");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    png_with_chunk(
        &src.join("a.png"),
        8,
        8,
        "parameters",
        "red fox in snow\nNegative prompt: blurry\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 1",
    );
    png_with_chunk(
        &src.join("b.png"),
        8,
        8,
        "parameters",
        "red fox in show\nNegative prompt: watermark\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 2",
    );
    png_with_chunk(
        &src.join("c.png"),
        8,
        8,
        "parameters",
        "nsfw secret prompt\nNegative prompt: bad hands\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 3",
    );
    let comfy = r#"{"1":{"class_type":"CLIPTextEncode","inputs":{"text":"comfy fox node"}}}"#;
    png_with_chunk(&src.join("d.png"), 8, 8, "prompt", comfy);

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 4).then_some(())).is_some());
    h.update(|r, cx| r.rebuild_all_metadata(cx));
    assert!(h.wait_for(|r| r.rebuilding_meta.is_none().then_some(())).is_some());

    // Mark c.png NSFW and hide NSFW.
    h.update(|r, cx| {
        let id_c = r.lib.entries[2].id;
        r.lib.set_nsfw(2, Some(NsfwState::ManualNsfw));
        let db_path = r.db_path.clone();
        let conn = crate::db::open(&db_path).unwrap();
        crate::db::set_nsfw(&conn, id_c, Some(NsfwState::ManualNsfw)).unwrap();
        r.toggle_hide_nsfw(cx);
    });

    // Open prompts view: Positive excludes c.png.
    h.update(|r, cx| r.open_prompts_dialog(cx));
    assert!(h.wait_for(|r| r.prompts_dialog.as_ref().is_some_and(|d| !d.loading).then_some(())).is_some());
    assert_eq!(h.read(|r| r.prompts_dialog.as_ref().unwrap().source), PromptSource::Positive);
    assert_eq!(h.read(|r| r.prompts_dialog.as_ref().unwrap().summary.unique), 2);

    // Token mode filtering.
    h.update(|r, cx| {
        let search = r.prompts_dialog.as_ref().unwrap().search.clone();
        search.update(cx, |s, cx| s.set_text("fox, snow", cx));
    });
    assert_eq!(h.read(|r| r.prompts_dialog.as_ref().unwrap().summary.unique), 1);

    // Full-text exact (distance 0) vs similarity (distance 10).
    h.update(|r, cx| {
        let search = r.prompts_dialog.as_ref().unwrap().search.clone();
        search.update(cx, |s, cx| s.set_text("red fox in snow", cx));
        r.set_prompts_full_text(true, cx);
        r.set_prompts_distance(0, cx);
    });
    assert_eq!(h.read(|r| r.prompts_dialog.as_ref().unwrap().summary.unique), 1);

    h.update(|r, cx| r.set_prompts_distance(10, cx));
    assert_eq!(h.read(|r| r.prompts_dialog.as_ref().unwrap().summary.unique), 2);

    // Switch to Negative tab (c.png excluded).
    h.update(|r, cx| {
        let search = r.prompts_dialog.as_ref().unwrap().search.clone();
        search.update(cx, |s, cx| s.set_text("", cx));
        r.set_prompts_full_text(false, cx);
        r.set_prompts_source(PromptSource::Negative, cx);
    });
    assert!(h.wait_for(|r| r.prompts_dialog.as_ref().is_some_and(|d| !d.loading).then_some(())).is_some());
    assert_eq!(h.read(|r| r.prompts_dialog.as_ref().unwrap().summary.unique), 2);

    // Switch to ComfyUI tab.
    h.update(|r, cx| r.set_prompts_source(PromptSource::ComfyNode, cx));
    assert!(h.wait_for(|r| r.prompts_dialog.as_ref().is_some_and(|d| !d.loading).then_some(())).is_some());
    assert_eq!(h.read(|r| r.prompts_dialog.as_ref().unwrap().summary.rows[0].text.clone()), "comfy fox node");

    // Apply ComfyUI prompt to gallery.
    h.update(|r, cx| r.apply_prompt_to_gallery("comfy fox node".into(), PromptSource::ComfyNode, cx));
    assert!(h.read(|r| r.prompts_dialog.is_none()));
    assert!(h.wait_for(|r| r.node_matches.is_some().then_some(())).is_some());
    assert_eq!(names(&mut h), vec!["d.png"]);
}

#[gpui::test]
fn prompts_view_auto_falls_back_to_comfy_when_positive_is_empty(cx: &mut TestAppContext) {
    let dir = TempDir::new("prompts-comfy-fallback");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    let comfy = r#"{"1":{"class_type":"CLIPTextEncode","inputs":{"text":"only comfy text"}}}"#;
    png_with_chunk(&src.join("only_comfy.png"), 8, 8, "prompt", comfy);

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 1).then_some(())).is_some());
    h.update(|r, cx| r.rebuild_all_metadata(cx));
    assert!(h.wait_for(|r| r.rebuilding_meta.is_none().then_some(())).is_some());

    h.update(|r, cx| r.open_prompts_dialog(cx));
    assert!(h.wait_for(|r| r.prompts_dialog.as_ref().is_some_and(|d| !d.loading).then_some(())).is_some());
    assert_eq!(h.read(|r| r.prompts_dialog.as_ref().unwrap().source), PromptSource::ComfyNode);
    assert_eq!(h.read(|r| r.prompts_dialog.as_ref().unwrap().summary.rows[0].text.clone()), "only comfy text");
}
