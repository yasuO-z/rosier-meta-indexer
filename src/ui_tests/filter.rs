//! Structured query syntax, field exclusions, detailed filter dialog, and
//! ComfyUI node filtering.

use super::*;
use crate::nsfw::NsfwState;
use crate::query::{FilterChip, NodeCmp, NodeOp, NodeRule, SearchFilter};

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

fn search_for(h: &mut Harness, text: &str) -> Vec<String> {
    h.update(|r, cx| r.search.update(cx, |s, cx| s.set_text(text, cx)));
    names(h)
}

#[gpui::test]
fn structured_query_and_exclusions_filter_grid_and_override_hide_nsfw(cx: &mut TestAppContext) {
    let dir = TempDir::new("filter-structured");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    png_with_chunk(
        &src.join("a.png"),
        16,
        9,
        "parameters",
        "red fox in snow\nNegative prompt: blurry\nSteps: 20, Sampler: Euler a, CFG scale: 7, Seed: 111, Model: anime_v1",
    );
    png_with_chunk(
        &src.join("b.png"),
        9,
        16,
        "parameters",
        "cyberpunk city\nNegative prompt: watermark\nSteps: 30, Sampler: DPM++ 2M, CFG scale: 6.5, Seed: 222, Model: sdxl_base",
    );
    png_with_chunk(
        &src.join("c.png"),
        10,
        10,
        "parameters",
        "quiet lake\nNegative prompt: lowres\nSteps: 40, Sampler: DPM++ 2M Karras, CFG scale: 8, Seed: 333, Model: sdxl_turbo",
    );

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 3).then_some(())).is_some());

    h.update(|r, cx| r.rebuild_all_metadata(cx));
    assert!(h.wait_for(|r| r.rebuilding_meta.is_none().then_some(())).is_some());

    // Attach shapes, rating, tag, and NSFW.
    h.update(|r, cx| {
        let [id0, id1, id2] = [r.lib.entries[0].id, r.lib.entries[1].id, r.lib.entries[2].id];
        r.lib.shapes.insert(id0, (1600, 900));
        r.lib.shapes.insert(id1, (900, 1600));
        r.lib.shapes.insert(id2, (1000, 1000));
        r.set_rating(0, 5, cx);
        r.set_rating(2, 4, cx);
        r.create_or_attach_tag("fox", &[0], cx);
        r.lib.set_nsfw(1, Some(NsfwState::ManualNsfw));
        r.toggle_hide_nsfw(cx);
    });

    // Global hide_nsfw hides b.png by default.
    assert_eq!(search_for(&mut h, ""), vec!["a.png", "c.png"]);
    assert_eq!(search_for(&mut h, "steps:>=25"), vec!["c.png"]);
    assert_eq!(search_for(&mut h, "nsfw:true"), vec!["b.png"]);
    assert_eq!(search_for(&mut h, "nsfw:any sampler:euler|dpm*"), vec!["a.png", "b.png", "c.png"]);
    assert_eq!(search_for(&mut h, "nsfw:any model:sdxl -neg:watermark"), vec!["c.png"]);
    assert_eq!(search_for(&mut h, "rating:>=4"), vec!["a.png", "c.png"]);
    assert_eq!(search_for(&mut h, "tag:fox"), vec!["a.png"]);
    assert_eq!(search_for(&mut h, "-tag:fox nsfw:any"), vec!["b.png", "c.png"]);
    assert_eq!(search_for(&mut h, "size:landscape"), vec!["a.png"]);
}

#[gpui::test]
fn comfy_node_filter_one_click_and_filter_chips(cx: &mut TestAppContext) {
    let dir = TempDir::new("filter-comfy");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    let g1 = r#"{"3":{"class_type":"KSampler","inputs":{"steps":20,"sampler_name":"euler","model":["4",0]}},"4":{"class_type":"CheckpointLoaderSimple","inputs":{"ckpt_name":"base.safetensors"}}}"#;
    let g2 = r#"{"3":{"class_type":"KSampler","inputs":{"steps":35,"sampler_name":"euler","model":["4",0]}},"4":{"class_type":"CheckpointLoaderSimple","inputs":{"ckpt_name":"base.safetensors"}},"5":{"class_type":"LoraLoader","inputs":{"lora_name":"detail.safetensors"}}}"#;
    png_with_chunk(&src.join("a.png"), 8, 8, "prompt", g1);
    png_with_chunk(&src.join("b.png"), 8, 8, "prompt", g2);

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 2).then_some(())).is_some());

    h.update(|r, cx| r.rebuild_all_metadata(cx));
    assert!(h.wait_for(|r| r.rebuilding_meta.is_none().then_some(())).is_some());

    // One-click filter for KSampler.steps = 35 -> only b.png.
    h.update(|r, cx| r.add_comfy_node_filter("KSampler".into(), "steps".into(), "35".into(), cx));
    assert!(h.wait_for(|r| r.node_matches.as_ref().map(|_| ())).is_some());
    assert_eq!(names(&mut h), vec!["b.png"]);
    assert_eq!(h.read(|r| r.filter.active_chips().len()), 1);

    // Replace with NOT LoraLoader -> only a.png.
    h.update(|r, cx| {
        let filter = SearchFilter {
            node_rules: vec![NodeRule {
                active: true,
                op: NodeOp::Not,
                node: "LoraLoader".into(),
                property: String::new(),
                cmp: NodeCmp::Contains,
                value: String::new(),
            }],
            ..Default::default()
        };
        r.apply_filter(filter, cx);
    });
    let id_a = h.read(|r| r.lib.entries[0].id);
    assert!(
        h.wait_for(|r| r.node_matches.as_ref().is_some_and(|s| s.len() == 1 && s.contains(&id_a)).then_some(()))
            .is_some()
    );
    assert_eq!(names(&mut h), vec!["a.png"]);

    // Removing the chip restores all items.
    h.update(|r, cx| r.remove_filter_chip(FilterChip::NodeRule(0), cx));
    assert!(h.read(|r| r.node_matches.is_none()));
    assert_eq!(names(&mut h), vec!["a.png", "b.png"]);
}
