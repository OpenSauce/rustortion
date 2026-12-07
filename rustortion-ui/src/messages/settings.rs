use iced::widget::scrollable::AbsoluteOffset;

use crate::i18n::Language;

#[derive(Debug, Clone)]
pub enum SettingsMessage {
    Open,
    Close,
    Apply,
    RefreshPorts,
    InputPortChanged(String),
    OutputLeftPortChanged(String),
    OutputRightPortChanged(String),
    BufferSizeChanged(u32),
    SampleRateChanged(u32),
    LanguageChanged(Language),
    NamDirChanged(String),
    /// Saves the typed models path and rescans: `Rescan Models` or Enter in the field (SE-10).
    RescanNamModels,
    OpenRecordingsFolder,
    /// The body's scroll position, kept while a child sheet is open (SE-8).
    Scrolled(AbsoluteOffset),
}
