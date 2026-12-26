//! Custom tags, sidebar AND/OR filtering, multi-select, and bulk operations.

use super::*;
use crate::nsfw::NsfwState;
use crate::tags::TagMode;

#[gpui::test]
fn tags_create_attach_filter_and_or_rename_delete_and_persist(cx: &mut TestAppContext) {
    let dir = TempDir::new("tags-ui");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    picture(&src.join("a.png"), 64, 64, 1);
    picture(&src.join("b.png"), 64, 64, 2);
    picture(&src.join("c.png"), 64, 64, 3);

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 3).then_some(())).is_some());

    h.update(|r, cx| {
        r.create_or_attach_tag("fox", &[0, 1], cx).unwrap();
        r.create_or_attach_tag("snow", &[1], cx).unwrap();
    });
    assert_eq!(h.read(|r| r.lib.tags.len()), 2);

    // Filter by fox -> [0, 1]; add snow under AND -> [1]; switch to OR -> [0, 1].
    h.update(|r, cx| {
        let id = r.lib.find_tag_by_name("fox").unwrap().id;
        r.toggle_tag_filter(id, cx);
    });
    assert_eq!(h.read(|r| r.shown.clone()), vec![0, 1]);

    h.update(|r, cx| {
        let id = r.lib.find_tag_by_name("snow").unwrap().id;
        r.toggle_tag_filter(id, cx);
    });
    assert_eq!(h.read(|r| r.tag_mode), TagMode::And);
    assert_eq!(h.read(|r| r.shown.clone()), vec![1]);

    h.update(|r, cx| r.toggle_tag_mode(cx));
    assert_eq!(h.read(|r| r.tag_mode), TagMode::Or);
    assert_eq!(h.read(|r| r.shown.clone()), vec![0, 1]);

    // Rename fox -> vixen; duplicate rename to snow is rejected.
    let dup = h.update(|r, cx| {
        let id = r.lib.find_tag_by_name("fox").unwrap().id;
        r.rename_tag(id, "SNOW", cx)
    });
    assert_eq!(dup, Err("tags.duplicate"));
    let ok = h.update(|r, cx| {
        let id = r.lib.find_tag_by_name("fox").unwrap().id;
        r.rename_tag(id, "vixen", cx)
    });
    assert_eq!(ok, Ok(()));

    // Wait for mark writer to flush tag creation/rename to SQLite.
    let db_path = h.read(|r| r.db_path.clone());
    assert!(
        h.wait_for(|_| {
            let conn = crate::db::open(&db_path).ok()?;
            let tags = crate::db::tags(&conn).ok()?;
            let has_vixen = tags.iter().any(|t| t.name == "vixen");
            let has_snow = tags.iter().any(|t| t.name == "snow");
            let map = crate::db::item_tags(&conn).ok()?;
            (has_vixen && has_snow && map.len() == 2).then_some(())
        })
        .is_some(),
        "tags and item_tags persisted in SQLite"
    );

    h.update(|r, _| r.save_session());
    let mut h = h.restart(cx);
    assert!(h.wait_for(|r| (r.lib.tags.len() == 2).then_some(())).is_some());
    assert_eq!(h.read(|r| r.lib.tags.iter().map(|t| t.name.clone()).collect::<Vec<_>>()), vec!["snow", "vixen"]);

    let real_snow_id = h.read(|r| r.lib.find_tag_by_name("snow").unwrap().id);
    h.update(|r, cx| {
        r.toggle_tag_filter(real_snow_id, cx);
        r.delete_tag(real_snow_id, cx);
    });
    assert!(h.read(|r| r.tag_filter.is_empty()));
    assert_eq!(h.read(|r| r.shown.len()), 3);

    assert!(
        h.wait_for(|_| {
            let conn = crate::db::open(&db_path).ok()?;
            let tags = crate::db::tags(&conn).ok()?;
            (tags.len() == 1 && tags[0].name == "vixen").then_some(())
        })
        .is_some(),
        "deleted tag removed from SQLite"
    );
}

#[gpui::test]
fn multi_select_and_bulk_actions_update_tags_nsfw_rating_and_favorite(cx: &mut TestAppContext) {
    let dir = TempDir::new("tags-bulk");
    let src = dir.0.join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    for name in ["a.png", "b.png", "c.png", "d.png"] {
        picture(&src.join(name), 64, 64, 4);
    }

    let mut h = Harness::open_in(cx, dir, vec![src]);
    assert!(h.wait_for(|r| (r.lib.entries.len() == 4).then_some(())).is_some());

    // Toggle select 0, then Shift-range to 2 -> {0, 1, 2}.
    h.update(|r, cx| r.toggle_select_tile(0, cx));
    h.update(|r, cx| r.range_select_tile(2, cx));
    assert_eq!(h.read(|r| r.selected_set.len()), 3);
    assert!(h.read(|r| (0..=2).all(|i| r.selected_set.contains(&i))));

    // Bulk apply tag, NSFW, rating, favorite.
    h.update(|r, cx| {
        r.create_or_attach_tag("batch", &r.bulk_targets(), cx).unwrap();
        r.bulk_set_nsfw(true, cx);
        r.bulk_set_rating(4, cx);
        r.bulk_set_favorite(true, cx);
    });
    let tag_id = h.read(|r| r.lib.find_tag_by_name("batch").unwrap().id);
    for i in 0..=2 {
        assert!(h.read(|r| r.lib.item_has_tag(i, tag_id)));
        assert_eq!(h.read(|r| r.lib.nsfw_state(i)), Some(NsfwState::ManualNsfw));
        assert_eq!(h.read(|r| r.lib.rating(i)), 4);
        assert!(h.read(|r| r.lib.is_favorite(i)));
    }
    assert!(!h.read(|r| r.lib.item_has_tag(3, tag_id)));
    assert_eq!(h.read(|r| r.lib.rating(3)), 0);

    // Bulk remove tag.
    assert_eq!(h.read(|r| r.bulk_common_tags().len()), 1);
    h.update(|r, cx| {
        let id = r.lib.find_tag_by_name("batch").unwrap().id;
        r.bulk_remove_tag(id, cx);
    });
    let tag_id = h.read(|r| r.lib.find_tag_by_name("batch").unwrap().id);
    for i in 0..=2 {
        assert!(!h.read(|r| r.lib.item_has_tag(i, tag_id)));
    }

    // Ctrl+A selects all, Escape clears selection without leaving Browse.
    h.keys("ctrl-a");
    assert_eq!(h.read(|r| r.selected_set.len()), 4);
    h.keys("escape");
    assert!(h.read(|r| r.selected_set.is_empty() && r.screen == Screen::Browse));

    // Verify persisted in SQLite.
    let db_path = h.read(|r| r.db_path.clone());
    let ids = h.read(|r| [0, 1, 2].map(|i| r.lib.entries[i].id));
    assert!(
        h.wait_for(|_| {
            let conn = crate::db::open(&db_path).ok()?;
            let ratings = crate::db::ratings(&conn).ok()?;
            let favs = crate::db::favorites(&conn).ok()?;
            let nsfw = crate::db::nsfw(&conn).ok()?;
            let item_tags = crate::db::item_tags(&conn).ok()?;
            ids.iter()
                .all(|id| {
                    ratings.get(id) == Some(&4)
                        && favs.contains(id)
                        && nsfw.get(id) == Some(&NsfwState::ManualNsfw)
                        && !item_tags.contains_key(id)
                })
                .then_some(())
        })
        .is_some(),
        "bulk updates persisted in SQLite"
    );
}
