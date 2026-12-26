//! The library's right-side metadata inspector panel.

use super::*;
use crate::theme;

#[gpui::test]
fn i_key_toggles_browse_inspector_loads_ai_meta_and_persists_in_session(cx: &mut TestAppContext) {
    let dir = TempDir::new("inspector");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    let img_path = src.join("gen.png");
    let mut enc = png::Encoder::new(std::fs::File::create(&img_path).unwrap(), 8, 8);
    enc.set_color(png::ColorType::Rgb);
    enc.add_text_chunk(
        "parameters".into(),
        "a red fox in snow\nNegative prompt: blurry, lowres\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 42"
            .into(),
    )
    .unwrap();
    enc.write_header().unwrap().write_image_data(&[120; 8 * 8 * 3]).unwrap();

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(!h.read(|r| r.inspector_visible), "closed by default");

    h.keys("i");
    assert!(h.read(|r| r.inspector_visible), "opened by I");

    let loaded = h.wait_for(|r| {
        let (_, _, info) = r.browse_info.as_ref()?;
        info.generation.clone()
    });
    let g = loaded.expect("AI generation metadata loaded for selected image");
    assert_eq!(g.tool, "AUTOMATIC1111");
    assert_eq!(g.prompt, "a red fox in snow");
    assert_eq!(g.negative.as_deref(), Some("blurry, lowres"));
    assert!(g.settings.as_deref().is_some_and(|s| s.starts_with("Steps: 20")));

    h.update(|r, _| r.save_session());
    let mut h = h.restart(cx);
    assert!(h.read(|r| r.inspector_visible), "persisted across restart");

    h.keys("i");
    assert!(!h.read(|r| r.inspector_visible), "closed by I again");
}

#[gpui::test]
fn rebuild_all_metadata_parses_comfy_nodes_and_preserves_user_marks(cx: &mut TestAppContext) {
    let dir = TempDir::new("inspector-rebuild");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    let img_path = src.join("comfy.png");
    let graph = r#"{"3":{"class_type":"KSampler","inputs":{"seed":7,"steps":18,"cfg":6.5,"sampler_name":"euler","model":["4",0],"positive":["5",0],"negative":["6",0]}},"4":{"class_type":"CheckpointLoaderSimple","inputs":{"ckpt_name":"sdxl.safetensors"}},"5":{"class_type":"CLIPTextEncode","inputs":{"text":"starry sky"}},"6":{"class_type":"CLIPTextEncode","inputs":{"text":"blur"}}}"#;
    let mut enc = png::Encoder::new(std::fs::File::create(&img_path).unwrap(), 8, 8);
    enc.set_color(png::ColorType::Rgb);
    enc.add_text_chunk("prompt".into(), graph.into()).unwrap();
    enc.write_header().unwrap().write_image_data(&[100; 8 * 8 * 3]).unwrap();

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 1).then_some(())).is_some());
    let id = h.read(|r| r.lib.entries[0].id);
    let db_path = h.read(|r| r.db_path.clone());
    {
        let conn = crate::db::open(&db_path).unwrap();
        crate::db::set_rating(&conn, id, 5).unwrap();
        crate::db::set_favorite(&conn, id, true).unwrap();
        conn.execute("INSERT INTO nsfw (item_id, state) VALUES (?1, 1)", [id]).unwrap();
        conn.execute("INSERT INTO tag (name) VALUES ('keep-tag')", []).unwrap();
        let tag_id = conn.last_insert_rowid();
        conn.execute("INSERT INTO item_tag (item_id, tag_id) VALUES (?1, ?2)", rusqlite::params![id, tag_id]).unwrap();
    }

    h.update(|r, cx| {
        r.inspector_visible = true;
        r.rebuild_all_metadata(cx);
    });
    assert!(h.wait_for(|r| r.rebuilding_meta.is_none().then_some(())).is_some());

    let conn = crate::db::open(&db_path).unwrap();
    let meta = crate::db::get_ai_meta(&conn, id).unwrap().unwrap().unwrap();
    assert_eq!(meta.tool, "ComfyUI");
    assert_eq!(meta.prompt, "starry sky");
    assert_eq!(meta.steps, Some(18));
    assert_eq!(meta.model.as_deref(), Some("sdxl.safetensors"));
    assert_eq!(meta.nodes.len(), 4);
    assert_eq!(crate::db::ratings(&conn).unwrap()[&id], 5);
    assert_eq!(crate::db::favorites(&conn).unwrap(), vec![id]);
    assert_eq!(conn.query_row("SELECT COUNT(*) FROM nsfw", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(conn.query_row("SELECT COUNT(*) FROM item_tag", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
}

#[gpui::test]
fn inspector_single_click_updates_pane_and_double_click_opens_viewer(cx: &mut TestAppContext) {
    let dir = TempDir::new("inspector-clicks");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    for (name, prompt) in [("a.png", "first prompt"), ("b.png", "second prompt")] {
        let img_path = src.join(name);
        let mut enc = png::Encoder::new(std::fs::File::create(&img_path).unwrap(), 8, 8);
        enc.set_color(png::ColorType::Rgb);
        enc.add_text_chunk("parameters".into(), format!("{prompt}\nSteps: 10, Sampler: Euler, CFG scale: 7, Seed: 1"))
            .unwrap();
        enc.write_header().unwrap().write_image_data(&[120; 8 * 8 * 3]).unwrap();
    }

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.shown.len() == 2).then_some(())).is_some());
    h.keys("i");
    h.settle();
    assert!(h.read(|r| r.inspector_visible));

    let (second, second_id, expected_prompt) = h.read(|r| {
        let i = r.shown[1];
        let e = &r.lib.entries[i];
        let prompt = if e.path.ends_with("a.png") { "first prompt" } else { "second prompt" };
        (i, e.id, prompt)
    });
    let tile_at = |h: &mut Harness, col: usize| {
        h.read(|r| {
            let side = if r.sidebar_visible { r.sidebar_shown + theme::GUTTER } else { 0.0 };
            let x = theme::GUTTER + side + theme::GRID_PAD + col as f32 * r.cell_w + (r.cell_w - theme::TILE_GAP) / 2.0;
            let search_row = if r.titlebar_h == 0.0 { 34.0 } else { 0.0 };
            let y = r.titlebar_h + theme::GUTTER + search_row + 8.0 + (r.cell_w - theme::TILE_GAP) / 2.0;
            point(px(x), px(y))
        })
    };

    let tile1 = tile_at(&mut h, 1);
    press(&mut h, tile1, 1);
    assert_eq!(h.read(|r| r.screen), Screen::Browse);
    assert_eq!(h.read(|r| r.selected), Some(second));
    let loaded = h.wait_for(|r| {
        let (id, _, info) = r.browse_info.as_ref()?;
        (*id == second_id).then(|| info.generation.clone())?
    });
    assert_eq!(loaded.expect("AI meta for clicked tile").prompt, expected_prompt);

    press(&mut h, tile1, 1);
    press(&mut h, tile1, 2);
    assert_eq!(h.read(|r| r.screen), Screen::Split);
    assert_eq!(h.read(|r| r.panes[0].current()), Some(second));

    h.keys("escape");
    h.keys("i");
    h.settle();
    assert!(!h.read(|r| r.inspector_visible));

    let tile0 = tile_at(&mut h, 0);
    press(&mut h, tile0, 1);
    assert_eq!(h.read(|r| r.screen), Screen::Split);
}
