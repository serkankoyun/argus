//! Shared guards for text that comes from outside Argus (another program's
//! output, a remote frame) before it reaches the terminal.

/// Characters that are invisible or reorder text (Unicode `Cf` and bidi
/// controls), as inclusive ranges. Terminal output must not carry them: they
/// hide or reverse what is shown.
const INVISIBLE: &[(char, char)] = &[
    ('\u{00AD}', '\u{00AD}'),
    ('\u{061C}', '\u{061C}'),
    ('\u{180E}', '\u{180E}'),
    ('\u{200B}', '\u{200F}'),
    ('\u{202A}', '\u{202E}'),
    ('\u{2060}', '\u{206F}'),
    ('\u{FEFF}', '\u{FEFF}'),
    ('\u{FFF9}', '\u{FFFB}'),
    ('\u{E0001}', '\u{E0001}'),
    ('\u{E0020}', '\u{E007F}'),
];

/// Control characters (C0 including ESC, DEL, C1) and the invisible ones above.
pub fn is_unsafe(c: char) -> bool {
    c.is_control() || INVISIBLE.iter().any(|(a, b)| (*a..=*b).contains(&c))
}

/// Text safe to draw: control and invisible characters removed (line breaks
/// and tabs become spaces), runs of white space collapsed, trimmed and cut to
/// `max` characters with an ellipsis.
pub fn safe_text(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if is_unsafe(c) {
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    cut(&out, max)
}

/// Cuts to `n` characters, ending with an ellipsis when something was left out.
pub fn cut(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        s.to_string()
    }
}

/// An identifier: `^[A-Za-z0-9][A-Za-z0-9._:-]{0,63}$` (ASCII only).
pub fn valid_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b':' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Escape, control and invisible forms: none may survive.
    #[test]
    fn safe_text_strips_every_hidden_form() {
        let attacks = [
            ("csi", "a\u{1b}[31mb"),
            ("osc", "a\u{1b}]0;title\u{7}b"),
            ("bel", "a\u{7}b"),
            ("c1-csi", "a\u{9b}31mb"),
            ("c1-nel", "a\u{85}b"),
            ("del", "a\u{7f}b"),
            ("nul", "a\u{0}b"),
            ("rlo", "a\u{202E}b"),
            ("lri", "a\u{2066}b"),
            ("zwsp", "a\u{200B}b"),
            ("zwj", "a\u{200D}b"),
            ("bom", "\u{FEFF}ab"),
            ("alm", "a\u{061C}b"),
            ("shy", "a\u{00AD}b"),
            ("mvs", "a\u{180E}b"),
            ("tag", "a\u{E0041}b"),
            ("anchor", "a\u{FFF9}b"),
        ];
        let missed: Vec<_> = attacks
            .iter()
            .filter(|(_, s)| safe_text(s, 120).chars().any(is_unsafe))
            .map(|(n, _)| *n)
            .collect();
        assert!(missed.is_empty(), "survived: {missed:?}");
        assert_eq!(safe_text("a\u{1b}[31mb", 120), "a[31mb");
    }

    /// Ordinary business text passes unchanged.
    #[test]
    fn safe_text_keeps_plain_text() {
        let plain = [
            "Rule R-12 fired 3 times",
            "Tutar: 1.250,00 TL (%18 KDV)",
            "2026-12-09 14:05 UTC",
            "Çağrı merkezi · İşlem özeti — ğüşöçı",
            "table.column = 'x'",
            "+90 212 555 01 02",
            "IBAN TR00 0000 0000 0000 0000 0000 00",
            "emoji-free ► █ ░ ✓",
        ];
        let changed: Vec<_> = plain.iter().filter(|s| safe_text(s, 120) != **s).collect();
        assert!(changed.is_empty(), "changed: {changed:?}");
        assert_eq!(safe_text("  a \n\t b  ", 120), "a b");
        assert_eq!(safe_text(&"x".repeat(300), 120).chars().count(), 120);
        assert!(safe_text(&"x".repeat(300), 120).ends_with('…'));
    }

    #[test]
    fn ids_are_strict() {
        let (max, over) = ("a".repeat(64), "a".repeat(65));
        let cases = [
            ("R0", true),
            ("f-12", true),
            ("rule.name:v2", true),
            (max.as_str(), true),
            (over.as_str(), false),
            ("", false),
            ("-x", false),
            ("a b", false),
            ("a/b", false),
            ("ıd", false),
            ("１２", false),
            ("a\u{1b}", false),
        ];
        let wrong: Vec<_> = cases
            .iter()
            .filter(|(s, ok)| valid_id(s) != *ok)
            .map(|(s, _)| *s)
            .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}
