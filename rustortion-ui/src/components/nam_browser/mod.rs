use std::collections::HashSet;

use crate::stages::StageConfig;
use selection::ChainEdit;

pub mod cab;
mod look;
mod pane;
pub mod selection;
pub mod status;
pub mod tree;
mod view;

pub use pane::{ADD_HINT, STAGE_SCROLL_ID, WORD_HINT, add_hint, word_hint};
pub use view::{FILTER_ID, NamViewContext};

/// The status slot key of a failed models rescan, so the rescan that works takes it down.
pub const RESCAN_STATUS_KEY: &str = "nam_rescan";

/// What the left list shows (LS-1). The window's, never stored; starts on Models (LS-2).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ListMode {
    #[default]
    Models,
    Irs,
}

/// One list mode's own filter text and open folders (LS-2).
#[derive(Debug, Default, PartialEq, Eq)]
struct ListState {
    filter: String,
    open_folders: HashSet<String>,
}

#[derive(Debug, Default)]
pub struct NamBrowser {
    mode: ListMode,
    models: ListState,
    irs: ListState,
    focus: Option<usize>,
}

impl NamBrowser {
    pub const fn mode(&self) -> ListMode {
        self.mode
    }

    pub const fn set_mode(&mut self, mode: ListMode) {
        self.mode = mode;
    }

    const fn list(&self) -> &ListState {
        match self.mode {
            ListMode::Models => &self.models,
            ListMode::Irs => &self.irs,
        }
    }

    const fn list_mut(&mut self) -> &mut ListState {
        match self.mode {
            ListMode::Models => &mut self.models,
            ListMode::Irs => &mut self.irs,
        }
    }

    /// The open mode's filter text.
    pub fn filter(&self) -> &str {
        &self.list().filter
    }

    /// Sets the open mode's filter.
    pub fn set_filter(&mut self, filter: String) {
        self.list_mut().filter = filter;
    }

    /// Clears the Models filter, whichever mode is open.
    pub fn clear_models_filter(&mut self) {
        self.models.filter.clear();
    }

    /// Whether the open mode's list has `path` opened by hand.
    #[cfg(test)]
    pub fn folder_open(&self, path: &str) -> bool {
        self.list().open_folders.contains(path)
    }

    /// Opens a closed folder of the open mode's list, closes an open one.
    pub fn toggle_folder(&mut self, path: String) {
        let open = &mut self.list_mut().open_folders;
        if !open.remove(&path) {
            open.insert(path);
        }
    }

    pub const fn focus_stage(&mut self, idx: usize) {
        self.focus = Some(idx);
    }

    /// Call after every edit to `SharedApp::stages`.
    pub fn chain_edited(&mut self, edit: ChainEdit) {
        self.focus = selection::focus_after(self.focus, edit);
    }

    /// The selected NAM stage's chain index, resolved against the live chain.
    pub fn focused_stage(&self, stages: &[StageConfig]) -> Option<usize> {
        selection::resolve_focus(self.focus, stages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stages::{StageConfig, StageType};
    use rustortion_core::amp::stages::nam::NamConfig;

    #[test]
    fn browser_keeps_its_selection_on_the_same_stage() {
        use selection::ChainEdit;
        let nam = |m: &str| {
            StageConfig::Nam(NamConfig {
                model_name: Some(m.to_owned()),
                ..NamConfig::default()
            })
        };
        let level = || StageConfig::from(StageType::Level);

        let mut browser = NamBrowser::default();
        let mut chain = vec![level(), nam("a"), nam("b")];
        assert_eq!(
            browser.focused_stage(&chain),
            Some(1),
            "defaults to the first NAM stage"
        );

        browser.focus_stage(2);
        chain.remove(0);
        browser.chain_edited(ChainEdit::Removed(0));
        assert_eq!(
            browser.focused_stage(&chain),
            Some(1),
            "still the stage holding b"
        );

        chain.remove(1);
        browser.chain_edited(ChainEdit::Removed(1));
        assert_eq!(
            browser.focused_stage(&chain),
            Some(0),
            "falls to the first remaining NAM stage"
        );

        browser.toggle_folder("Pack".into());
        browser.toggle_folder("Pack".into());
        assert!(
            browser.models.open_folders.is_empty(),
            "toggling twice closes it again"
        );
    }

    #[test]
    fn clearing_the_models_filter_leaves_the_irs_filter_and_the_folders() {
        let mut browser = NamBrowser::default();
        browser.set_filter("plexi".into());
        browser.toggle_folder("Scene Amps".into());
        browser.set_mode(ListMode::Irs);
        browser.set_filter("v30".into());

        browser.clear_models_filter();
        assert_eq!(browser.filter(), "v30", "the IRs filter");
        browser.set_mode(ListMode::Models);
        assert_eq!(browser.filter(), "");
        assert!(browser.folder_open("Scene Amps"));
    }

    #[test]
    fn the_list_starts_on_models() {
        assert_eq!(NamBrowser::default().mode(), ListMode::Models);
    }

    #[test]
    fn each_mode_keeps_its_own_filter_and_open_folders() {
        let mut browser = NamBrowser::default();
        browser.set_filter("plexi".into());
        browser.toggle_folder("Scene Amps".into());

        browser.set_mode(ListMode::Irs);
        assert_eq!(browser.filter(), "", "IRs start with no filter");
        browser.set_filter("v30".into());
        browser.toggle_folder("Jesterdyne".into());

        browser.set_mode(ListMode::Models);
        assert_eq!(browser.filter(), "plexi");
        assert_eq!(
            browser.models,
            ListState {
                filter: "plexi".into(),
                open_folders: HashSet::from(["Scene Amps".to_owned()]),
            },
            "the IRs edits left Models alone"
        );

        browser.set_mode(ListMode::Irs);
        assert_eq!(browser.filter(), "v30");
        assert_eq!(
            browser.irs.open_folders,
            HashSet::from(["Jesterdyne".to_owned()])
        );
        // Closing in IRs mode leaves the Models folder open.
        browser.toggle_folder("Jesterdyne".into());
        assert!(browser.irs.open_folders.is_empty());
        assert!(browser.models.open_folders.contains("Scene Amps"));
    }
}
