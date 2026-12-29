//! The button that puts a page of the settings back to how rosier comes, and
//! takes that back.

use gpui::{Context, Stateful, prelude::*};

use super::Page;
use super::pages::small_button;
use crate::app::Rosier;
use crate::i18n::{self, t};
use crate::prefs::Settings;

/// All that a page can put back.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Kept {
    /// None follows the system, as the next does.
    language: Option<usize>,
    light: Option<bool>,
    crop_margins: bool,
    split_wide: bool,
    settings: Settings,
    nsfw_tags: String,
}

impl Kept {
    /// This with what is on `page` as rosier comes. None for a page without the
    /// button.
    ///
    /// The search has one switch, which deletes the prompts read. A password, a
    /// picture for the lock screen and private mode are no settings to lose
    /// with the others.
    fn as_it_comes(&self, page: Page) -> Option<Kept> {
        let usual = Settings::default();
        let mut new = self.clone();
        let s = &mut new.settings;
        match page {
            Page::General => {
                (s.start_in_library, s.save_memory) = (usual.start_in_library, usual.save_memory);
                (new.language, new.light) = (None, None);
            }
            Page::Viewer => {
                s.wheel_zooms = usual.wheel_zooms;
                s.magnifier = usual.magnifier;
                s.sharp_photos = usual.sharp_photos;
                (s.filmstrip, s.filmstrip_size) = (usual.filmstrip, usual.filmstrip_size);
            }
            Page::Books => {
                s.first_book = usual.first_book;
                s.sharp_books = usual.sharp_books;
                (new.crop_margins, new.split_wide) = (false, false);
            }
            Page::Library => {
                (s.video_tiles, s.book_tiles) = (usual.video_tiles, usual.book_tiles);
                (s.raw_with_jpeg, s.stack_bursts) = (usual.raw_with_jpeg, usual.stack_bursts);
            }
            Page::Privacy => {
                (s.blur_thumbs, s.blur_strength) = (usual.blur_thumbs, usual.blur_strength);
                (s.blur_nsfw, s.hide_nsfw, s.auto_tag_nsfw) = (usual.blur_nsfw, usual.hide_nsfw, usual.auto_tag_nsfw);
                s.civitai_sync = usual.civitai_sync;
                (s.hide_file_names, s.hide_folder_names) = (usual.hide_file_names, usual.hide_folder_names);
                (s.background, s.own_background) = (usual.background, usual.own_background);
                s.lock_after = usual.lock_after;
                new.nsfw_tags = crate::nsfw::DEFAULT_TAGS.to_string();
            }
            Page::Search | Page::About => return None,
        }
        Some(new)
    }
}

impl Rosier {
    fn kept(&self) -> Kept {
        Kept {
            language: (!self.lang_system).then(i18n::current),
            light: self.scheme_choice,
            crop_margins: self.crop_margins,
            split_wide: self.split_wide,
            settings: self.settings,
            nsfw_tags: self.nsfw_tags.clone(),
        }
    }

    fn put_back(&mut self, to: Kept, cx: &mut Context<Self>) {
        let now = self.kept();
        if now.language != to.language {
            match to.language {
                Some(language) => self.set_language(language, cx),
                None => self.follow_system_language(cx),
            }
        }
        self.scheme_choice = to.light;
        if now.crop_margins != to.crop_margins {
            self.toggle_crop(cx);
        }
        if now.split_wide != to.split_wide {
            self.toggle_split_wide(cx);
        }
        self.settings = to.settings;
        self.nsfw_tags = to.nsfw_tags;
        if let Some(window) = &self.settings_window {
            let tags = self.nsfw_tags.clone();
            window.nsfw_tags.update(cx, |input, cx| {
                input.set_initial(&tags);
                cx.notify();
            });
        }
        self.apply_memory(cx);
        let stacks = |s: &Settings| (s.raw_with_jpeg, s.stack_bursts);
        if stacks(&now.settings) != stacks(&to.settings) {
            self.reshow();
        }
        if now.settings.hide_nsfw != to.settings.hide_nsfw {
            self.lib.set_hide_nsfw(to.settings.hide_nsfw);
            self.reshow();
        }
        if now.settings.first_book != to.settings.first_book {
            self.set_first_book(to.settings.first_book, cx);
        }
        self.ambient_for = None;
        self.hover_tile(None, (0, 0), cx);
        cx.notify();
    }

    /// The button for the page that is open, if anything on it is not as rosier
    /// comes. Pressed, it takes that back until something else is set.
    pub(super) fn reset_button(&self, cx: &mut Context<Self>) -> Option<Stateful<gpui::Div>> {
        let window = self.settings_window.as_ref()?;
        let now = self.kept();
        let new = now.as_it_comes(window.page)?;
        let (label, to, undo) = match &window.undo {
            _ if new != now => (t("settings.reset"), new, Some(now)),
            Some(before) => (t("settings.undo"), before.clone(), None),
            None => return None,
        };
        Some(small_button("settings-reset", label).flex_none().on_click(cx.listener(move |this, _, _, cx| {
            this.put_back(to.clone(), cx);
            if let Some(window) = &mut this.settings_window {
                window.undo = undo.clone();
            }
        })))
    }
}
