// Enable pedantic lints globally, then allow the noisy ones we're not fixing.
#![warn(clippy::pedantic, clippy::nursery)]
#![allow(clippy::must_use_candidate, clippy::return_self_not_must_use)]
#![allow(clippy::similar_names)]
#![allow(clippy::too_many_lines)]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_lossless,
    clippy::cast_possible_wrap
)]
#![allow(clippy::missing_errors_doc, clippy::missing_panics_doc)]
#![allow(
    clippy::module_name_repetitions,
    clippy::items_after_statements,
    clippy::option_if_let_else,
    clippy::doc_markdown,
    clippy::float_cmp,
    clippy::match_same_arms,
    clippy::struct_field_names,
    clippy::needless_pass_by_value,
    clippy::unnecessary_wraps,
    clippy::if_not_else,
    clippy::match_wildcard_for_single_variants,
    clippy::single_match_else,
    clippy::unnested_or_patterns,
    clippy::trivially_copy_pass_by_ref
)]
#![allow(clippy::redundant_pub_crate, clippy::significant_drop_tightening)]

pub mod amp;
pub mod audio;
pub mod ir;
pub(crate) mod math;
pub mod metronome;
pub mod nam;
pub mod preset;
pub mod tuner;

use std::path::{Path, PathBuf};

/// `<config_dir>/rustortion`, the per-user folder both hosts share.
pub fn user_config_dir_in(config_dir: &Path) -> PathBuf {
    config_dir.join("rustortion")
}

/// [`user_config_dir_in`] the OS config dir; `None` without one, never a CWD fallback.
pub fn user_config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| user_config_dir_in(&dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_config_dir_is_rustortion_under_the_config_dir() {
        assert_eq!(
            user_config_dir_in(Path::new("/home/u/.config")),
            PathBuf::from("/home/u/.config/rustortion")
        );
    }
}
