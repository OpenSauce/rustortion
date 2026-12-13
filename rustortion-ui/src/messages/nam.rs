use crate::components::nam_browser::ListMode;

/// Messages from the NAM tab.
#[derive(Debug, Clone)]
pub enum NamTabMessage {
    /// The open list mode's filter text.
    FilterChanged(String),
    /// Folder path in the open list mode, as in `ListRow::Folder::path`.
    FolderToggled(String),
    /// Registry key of the model that was clicked.
    ModelClicked(String),
    /// Chain index picked in the switcher.
    StageFocused(usize),
    /// Select this chain index and switch to the NAM tab.
    OpenStage(usize),
    /// `+ NAM`: an empty NAM stage after the selected one, then selected (SW-7).
    AddStage,
    /// A part of the `Models | IRs` switch (LS-1).
    ListModeChosen(ListMode),
    Rescan,
    OpenFolder,
    /// Re-scan the IR folder and re-fetch the IR list (N-1); the selection stays.
    RescanIrs,
    OpenIrFolder,
    /// The how-to block's link: open the models site in the browser (NE-13).
    OpenModelSource,
    /// The player scrolled this mode's list to this offset (LM-1).
    ListScrolled(ListMode, f32),
}
