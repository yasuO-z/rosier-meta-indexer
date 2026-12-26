//! Per-tile NSFW blur, global hide exclusion, and auto-tagging re-evaluation.

use super::*;
use crate::nsfw::NsfwState;

fn lines(image: &gpui::RenderImage) -> Option<u64> {
    let (w, px) = (i32::from(image.size(0).width) as usize, image.as_bytes(0).unwrap());
    px.chunks(w * 4).map(|l| l.windows(5).step_by(4).map(|p| u64::from(p[0].abs_diff(p[4]))).sum::<u64>()).max()
}

fn striped_png(path: &Path, prompt: Option<&str>) {
    let mut enc = png::Encoder::new(std::fs::File::create(path).unwrap(), 256, 256);
    enc.set_color(png::ColorType::Rgb);
    if let Some(prompt) = prompt {
        enc.add_text_chunk("parameters".into(), format!("{prompt}\nSteps: 20, Sampler: Euler")).unwrap();
    }
    let mut data = Vec::with_capacity(256 * 256 * 3);
    for _y in 0..256 {
        for x in 0..256 {
            let v = if (x / 8) % 2 == 0 { 0 } else { 255 };
            data.extend([v, v, v]);
        }
    }
    enc.write_header().unwrap().write_image_data(&data).unwrap();
}

#[gpui::test]
fn nsfw_toggle_blurs_only_nsfw_tile_clears_ambient_hides_and_persists(cx: &mut TestAppContext) {
    let dir = TempDir::new("nsfw-ui");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    striped_png(&src.join("a.png"), None);
    striped_png(&src.join("b.png"), None);

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 2).then_some(())).is_some());
    let detail = |h: &mut Harness, i: usize| {
        let img = h.wait_for(|r| r.thumbs.get(i).cloned()).unwrap();
        lines(&img).unwrap()
    };

    let sharp_a = detail(&mut h, 0);
    let sharp_b = detail(&mut h, 1);
    assert!(sharp_a > 2000 && sharp_b > 2000, "{sharp_a}, {sharp_b}");

    // Select tile 0 and mark it NSFW with N.
    h.update(|r, cx| {
        r.select(0);
        cx.notify();
    });
    h.settle();
    h.keys("n");
    assert_eq!(h.read(|r| r.lib.nsfw_state(0)), Some(NsfwState::ManualNsfw));
    assert!(h.read(|r| r.ambient.is_none()), "ambient backdrop cleared for blurred NSFW selection");

    // Only tile 0 is blurred; tile 1 stays sharp.
    let blurred_a = detail(&mut h, 0);
    let still_sharp_b = detail(&mut h, 1);
    assert!(blurred_a * 4 < sharp_a, "expected blurred_a ({blurred_a}) << sharp_a ({sharp_a})");
    assert!(still_sharp_b * 10 > sharp_b * 9, "SFW tile must remain sharp ({still_sharp_b} vs {sharp_b})");

    // Toggle blur_nsfw off via status bar button -> tile 0 becomes sharp again.
    super::pointer::click(&mut h, "nsfw-blur-toggle");
    assert!(h.read(|r| !r.settings.blur_nsfw));
    let unblurred_a = detail(&mut h, 0);
    assert!(unblurred_a * 10 > sharp_a * 9, "unblurred_a ({unblurred_a}) vs sharp_a ({sharp_a})");

    // Toggle hide_nsfw on via status bar button -> tile 0 hidden from shown & counts.
    super::pointer::click(&mut h, "nsfw-hide-toggle");
    assert!(h.read(|r| r.settings.hide_nsfw));
    assert_eq!(h.read(|r| r.shown.clone()), vec![1]);
    assert_eq!(h.read(|r| r.lib.source_counts[0].all), 1);

    // Wait for mark writer to flush to SQLite before restart.
    let db_path = h.read(|r| r.db_path.clone());
    let id_a = h.read(|r| r.lib.entries[0].id);
    assert!(
        h.wait_for(|_| {
            let conn = crate::db::open(&db_path).ok()?;
            (crate::db::nsfw(&conn).ok()?.get(&id_a) == Some(&NsfwState::ManualNsfw)).then_some(())
        })
        .is_some(),
        "manual NSFW persisted in SQLite"
    );

    h.update(|r, _| r.save_session());
    let mut h = h.restart(cx);
    assert!(h.read(|r| !r.settings.blur_nsfw && r.settings.hide_nsfw));
    assert_eq!(h.read(|r| r.lib.nsfw_state(0)), Some(NsfwState::ManualNsfw));
    assert_eq!(h.read(|r| r.shown.clone()), vec![1]);
    assert_eq!(h.read(|r| r.lib.source_counts[0].all), 1);
}

#[gpui::test]
fn auto_nsfw_reevaluate_flags_matching_prompts_and_respects_manual_sfw_override(cx: &mut TestAppContext) {
    let dir = TempDir::new("nsfw-reeval");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    striped_png(&src.join("a_safe.png"), Some("red fox in snow"));
    striped_png(&src.join("b_explicit.png"), Some("explicit artwork"));
    striped_png(&src.join("c_custom.png"), Some("secret_tag landscape"));

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 3).then_some(())).is_some());

    h.update(|r, cx| r.reevaluate_nsfw(cx));
    assert!(h.wait_for(|r| r.reevaluating_nsfw.is_none().then_some(())).is_some());
    assert_eq!(h.read(|r| r.lib.nsfw_state(0)), None);
    assert_eq!(h.read(|r| r.lib.nsfw_state(1)), Some(NsfwState::AutoNsfw));
    assert_eq!(h.read(|r| r.lib.nsfw_state(2)), None);

    // Manually override item 1 to SFW.
    h.update(|r, cx| {
        r.toggle_nsfw(1, cx);
    });
    assert_eq!(h.read(|r| r.lib.nsfw_state(1)), Some(NsfwState::ManualSfw));

    // Update keywords to include secret_tag and re-evaluate.
    h.update(|r, cx| {
        r.nsfw_tags = "explicit, secret_tag".to_string();
        r.reevaluate_nsfw(cx);
    });
    assert!(h.wait_for(|r| r.reevaluating_nsfw.is_none().then_some(())).is_some());
    assert_eq!(h.read(|r| r.lib.nsfw_state(0)), None);
    assert_eq!(h.read(|r| r.lib.nsfw_state(1)), Some(NsfwState::ManualSfw), "manual SFW override preserved");
    assert_eq!(h.read(|r| r.lib.nsfw_state(2)), Some(NsfwState::AutoNsfw));

    let db_path = h.read(|r| r.db_path.clone());
    let [id0, id1, id2] = h.read(|r| [r.lib.entries[0].id, r.lib.entries[1].id, r.lib.entries[2].id]);
    assert!(
        h.wait_for(|_| {
            let conn = crate::db::open(&db_path).ok()?;
            let map = crate::db::nsfw(&conn).ok()?;
            (!map.contains_key(&id0)
                && map.get(&id1) == Some(&NsfwState::ManualSfw)
                && map.get(&id2) == Some(&NsfwState::AutoNsfw))
            .then_some(())
        })
        .is_some(),
        "DB reflects auto flags and manual override"
    );
}
