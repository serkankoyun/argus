//! `ARGUS_INTEL_TITLE`: an outside string that names a tab, so it is cleaned
//! and bounded like any other outside text.

use super::{intel_title, MAX_INTEL_TITLE};
use crate::source::text::is_unsafe;

#[test]
fn title_is_cleaned_bounded_and_never_empty() {
    let long = "x".repeat(100);
    let exact = "y".repeat(MAX_INTEL_TITLE);
    let over = "z".repeat(MAX_INTEL_TITLE + 1);
    let turkish = "ğüşiöçĞÜŞİÖÇ".repeat(3);
    // (raw value, expected)
    let cases: Vec<(Option<&str>, Option<String>)> = vec![
        (None, None),
        (Some(""), None),
        (Some("   \t\n"), None),
        // Only hidden characters leave nothing to show.
        (Some("\u{1b}"), None),
        (Some("\u{202E}\u{200B}\u{FEFF}"), None),
        (Some("\u{7}\u{9b}"), None),
        (Some("Acme Desk"), Some("Acme Desk".into())),
        (Some("  Acme \n Desk  "), Some("Acme Desk".into())),
        // The escape byte goes; the harmless rest stays as plain text.
        (Some("\u{1b}[31mRed"), Some("[31mRed".into())),
        (Some("a\u{1b}]0;x\u{7}b"), Some("a]0;xb".into())),
        (Some("a\u{202E}b"), Some("ab".into())),
        (Some(exact.as_str()), Some(exact.clone())),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .enumerate()
        .filter(|(_, (raw, want))| &intel_title(*raw) != want)
        .map(|(n, _)| n)
        .collect();
    assert!(wrong.is_empty(), "cases {wrong:?}");
    // Length counts characters, not bytes, and ends with an ellipsis.
    for raw in [long.as_str(), over.as_str(), turkish.as_str()] {
        let t = intel_title(Some(raw)).unwrap();
        assert_eq!(t.chars().count(), MAX_INTEL_TITLE, "{t:?}");
        assert!(t.ends_with('…'));
        assert!(!t.chars().any(is_unsafe));
    }
}
