use std::sync::Arc;

use rustortion_core::preset::manager::Baseline;
use rustortion_core::preset::{LibraryError, Preset, PresetList, PresetRef, SaveError, SaveMode};

#[derive(Debug, Clone)]
pub enum PresetMessage {
    /// Select a preset by name, a user preset before a factory one: MIDI, hotkeys, and the
    /// list and ‹ › over a local store (TB-4). Ignored while a prompt is up (TB-17).
    Select(String),
    /// Select this preset: the list and ‹ › over the shared library (m5). Ignored while a
    /// prompt is up (TB-17).
    Pick(PresetRef),
    /// Save under a new name. Prompts first if a preset by that name exists.
    Save(String),
    /// Save under a name that has already passed the overwrite confirmation.
    /// Kept separate from `Save` so confirming cannot re-trigger the prompt.
    SaveConfirmed(String),
    /// Write the rig over the selected preset; acts only while edited (TB-5).
    Update,
    /// Put the selected preset back as this window loaded or last saved it (TB-9).
    Revert,
    /// Delete a preset that has passed the delete prompt (TB-15); the `Delete` word asks first.
    Delete(String),
    /// Look for changes made outside this window (the 2 s tick, shared library only).
    Poll,
    /// A request to the preset I/O worker came back.
    Stored(StoreOutcome),
    /// The 1 s tick while a save or delete is out: past it, the slot says `Saving...` (TB-5a).
    BusyTick,
    Gui(PresetGuiMessage),
}

/// A preset I/O reply as the handler takes it back (PS-4).
#[derive(Debug, Clone)]
pub struct StoreOutcome {
    /// Call order: a reply's list replaces only a list from an earlier request.
    pub seq: u64,
    pub op: StoreOp,
    /// The library's list after the request; `None` when it has nothing new.
    pub list: Option<Arc<PresetList>>,
    /// A save's result is the baseline of the bytes it wrote.
    pub result: Result<Option<Baseline>, StoreFailure>,
}

#[derive(Debug, Clone)]
pub enum StoreOp {
    /// `from` is the selection when the save was sent.
    Save {
        preset: Box<Preset>,
        mode: SaveMode,
        from: Option<PresetRef>,
    },
    /// `next` is what the selection moves to if `target` is still selected (TB-15).
    Delete {
        target: PresetRef,
        next: Option<PresetRef>,
    },
    Poll,
}

/// Why a request failed, each with its own status line (§7). Clone, unlike `LibraryError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreFailure {
    NameReserved,
    ReadOnly,
    NameTaken,
    ChangedElsewhere,
    /// The system's reason, as the status line shows it.
    Write(String),
    Delete(String),
    Scan(String),
    WorkerGone,
}

impl From<SaveError> for StoreFailure {
    fn from(e: SaveError) -> Self {
        match e {
            SaveError::ReadOnly => Self::ReadOnly,
            SaveError::NameTaken => Self::NameTaken,
            SaveError::ChangedElsewhere => Self::ChangedElsewhere,
            SaveError::Serialize(e) => Self::Write(e.to_string()),
            SaveError::WriteFailed(e) => Self::Write(e.to_string()),
        }
    }
}

impl From<LibraryError> for StoreFailure {
    fn from(e: LibraryError) -> Self {
        match e {
            LibraryError::NameReserved => Self::NameReserved,
            LibraryError::ReadOnly => Self::ReadOnly,
            LibraryError::Save(e) => e.into(),
            LibraryError::Delete(e) => Self::Delete(e.root_cause().to_string()),
            LibraryError::Scan(e) => Self::Scan(e.root_cause().to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub enum PresetGuiMessage {
    CancelSave,
    ShowSave,
    NameChanged(String),
    /// `Yes` on the bar's prompt, overwrite or delete (the name predates the delete prompt).
    ConfirmOverwrite,
    /// `No` on the bar's prompt, or Esc; overwrite or delete.
    CancelOverwrite,
    /// The `Delete` word: ask about this preset in place (TB-15).
    AskDelete(String),
}
