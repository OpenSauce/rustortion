#[derive(Debug, Clone)]
pub enum PresetMessage {
    /// Select a preset: the list, ‹ ›, MIDI and hotkeys all send this (TB-4). Ignored while
    /// a prompt is up (TB-17).
    Select(String),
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
    Gui(PresetGuiMessage),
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
