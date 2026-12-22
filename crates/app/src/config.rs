use std::time::Duration;

pub const APP_ID: &str = "io.github.amirmwhdi.Corewatch";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default time between two samples.
pub const DEFAULT_SAMPLE_INTERVAL: Duration = Duration::from_millis(1000);

/// The commit this build came from: its hash, or empty when the source had
/// no git history (see `build.rs`).
pub const COMMIT: &str = include_str!(concat!(env!("OUT_DIR"), "/commit.txt"));

/// The newest release and what changed in it, from the metainfo (see
/// `build.rs`): its version, then the notes in the markup
/// `adw::AboutDialog` takes.
pub const RELEASE_VERSION: &str = include_str!(concat!(env!("OUT_DIR"), "/release-version.txt"));
pub const RELEASE_NOTES: &str = include_str!(concat!(env!("OUT_DIR"), "/release-notes.txt"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_notes_are_of_this_version() {
        assert_eq!(RELEASE_VERSION, VERSION);
        assert!(RELEASE_NOTES.starts_with('<') && RELEASE_NOTES.ends_with('>'));
        assert!(RELEASE_NOTES.contains("<li>"), "{RELEASE_NOTES}");
        assert!(COMMIT.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
