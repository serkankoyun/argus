//! Leak check for tracked text: this repository is public, so its text must not
//! carry personal home folders or private names.
//!
//! - Always: a home folder with a real-looking user name (`/home/` or `Users\`
//!   followed by a name), except generic placeholders such as `me` or `runner`.
//! - With `ARGUS_LEAK_WORDS` set (comma-separated, kept on the maintainer's
//!   machine only): none of those words, case-insensitive with Turkish letters
//!   folded. Failures name only `file:line`, never the word.
//!
//! Without `ARGUS_LEAK_WORDS` the word check is skipped with a warning.

use std::path::{Path, PathBuf};

/// Top-level files and folders that hold tracked text.
const ROOT_FILES: &[&str] = &["Cargo.toml"];
const ROOT_DIRS: &[&str] = &[
    "src",
    "locales",
    "docs",
    "tests",
    "packaging",
    ".github",
    "bucket",
    "Formula",
];
/// Folders never scanned (local run notes, build output, git data).
const SKIP_DIRS: &[&str] = &["runs", "target", ".git"];
/// Placeholder user names allowed after `/home/` and `Users\`.
const HOME_OK: &[&str] = &["me", "u", "user", "runner", "linuxbrew"];
const USERS_OK: &[&str] = &["<you>", "me", "runneradmin", "Public"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every text file under the scanned roots (binary files are skipped).
fn files() -> Vec<PathBuf> {
    let root = root();
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_file() && (name.ends_with(".md") || ROOT_FILES.contains(&name.as_str())) {
                out.push(p);
            }
        }
    }
    for d in ROOT_DIRS {
        walk(&root.join(d), &mut out);
    }
    out.sort();
    out
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        let p = e.path();
        if kind.is_dir() {
            if !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()) {
                walk(&p, out);
            }
        } else if kind.is_file() {
            out.push(p);
        }
    }
}

/// The file as text, or `None` for binary content.
fn text(p: &Path) -> Option<String> {
    let bytes = std::fs::read(p).ok()?;
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn rel(p: &Path) -> String {
    p.strip_prefix(root())
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Lower case with Turkish letters folded to ASCII, so `İ`, `I`, `ı` and `i`
/// (and `Ş`/`s`, `Ğ`/`g`, ...) compare equal.
fn fold(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            'İ' | 'I' | 'ı' => "i".chars().collect::<Vec<_>>(),
            'Ş' | 'ş' => vec!['s'],
            'Ğ' | 'ğ' => vec!['g'],
            'Ü' | 'ü' => vec!['u'],
            'Ö' | 'ö' => vec!['o'],
            'Ç' | 'ç' => vec!['c'],
            c => c.to_lowercase().collect(),
        })
        .collect()
}

/// User names that follow `marker` in `line`.
fn names_after<'a>(line: &'a str, marker: &str) -> Vec<&'a str> {
    line.match_indices(marker)
        .map(|(i, m)| {
            let rest = &line[i + m.len()..];
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '<' | '>')))
                .unwrap_or(rest.len());
            &rest[..end]
        })
        .filter(|n| !n.is_empty())
        .collect()
}

/// `file:line` of every personal-looking home folder in `text`.
fn home_hits(name: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let bad_home = names_after(line, "/home/")
            .into_iter()
            .any(|u| !HOME_OK.contains(&u));
        let bad_users = ["Users\\\\", "Users\\"]
            .iter()
            .flat_map(|m| names_after(line, m))
            .any(|u| !USERS_OK.contains(&u));
        if bad_home || bad_users {
            out.push(format!("{name}:{}", n + 1));
        }
    }
    out
}

/// `file:line` of every line that contains one of `words` (already folded).
fn word_hits(name: &str, text: &str, words: &[String]) -> Vec<String> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            let l = fold(line);
            words.iter().any(|w| l.contains(w.as_str()))
        })
        .map(|(n, _)| format!("{name}:{}", n + 1))
        .collect()
}

/// The words to look for, from the raw variable value: folded, empty entries
/// dropped (an empty word would match every line); `None` when none are left.
fn parse_words(raw: Option<&str>) -> Option<Vec<String>> {
    let words: Vec<String> = raw?
        .split(',')
        .map(|w| fold(w.trim()))
        .filter(|w| !w.is_empty())
        .collect();
    (!words.is_empty()).then_some(words)
}

fn leak_words() -> Option<Vec<String>> {
    parse_words(std::env::var("ARGUS_LEAK_WORDS").ok().as_deref())
}

/// Every hit (`file:line`) in `files` (name, text): home folders always, the
/// words only when there are some.
fn scan(files: &[(String, String)], words: Option<&[String]>) -> Vec<String> {
    let mut hits = Vec::new();
    for (name, t) in files {
        hits.extend(home_hits(name, t));
        if let Some(w) = words {
            hits.extend(word_hits(name, t, w));
        }
    }
    hits
}

/// The failure text: places only, never the text that matched.
fn failure(hits: &[String]) -> String {
    format!("private names at:\n{}", hits.join("\n"))
}

#[test]
fn tracked_text_has_no_private_names() {
    let words = leak_words();
    if words.is_none() {
        eprintln!("warning: ARGUS_LEAK_WORDS is not set; only the home-folder check runs");
    }
    let mut files_text = Vec::new();
    for p in files() {
        if let Some(t) = text(&p) {
            files_text.push((rel(&p), t));
        }
    }
    let scanned = files_text.len();
    let hits = scan(&files_text, words.as_deref());
    assert!(scanned > 20, "scanned only {scanned} files");
    assert!(hits.is_empty(), "{}", failure(&hits));
}

#[test]
fn leak_rules_catch_and_spare() {
    // (line, has a home-folder leak). Built at run time so this file does
    // not trip the scan itself.
    let home = |rest: &str| ["/ho", "me/", rest].concat();
    let users = |sep: &str, rest: &str| ["C:", sep, "Us", "ers", sep, rest].concat();
    let cases = [
        (format!("cd {}", home("alice/work")), true),
        (users("\\", "Bob\\AppData"), true),
        (users("\\\\", "bob\\\\x"), true),
        (format!("BIN={}", home("me/.local/bin/argus")), false),
        (home("runner/work/argus"), false),
        (home("linuxbrew/.linuxbrew/bin/argus"), false),
        (users("\\", "<you>\\scoop"), false),
        (users("\\", "runneradmin\\x"), false),
        (format!("a \"{}\" prefix with no name", home("")), false),
        ("plain text about homes".to_string(), false),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .filter(|(line, leak)| home_hits("f", line).is_empty() == *leak)
        .map(|(line, _)| line.as_str())
        .collect();
    assert!(wrong.is_empty(), "misjudged: {wrong:?}");

    let words = vec![fold("Örnekİsim"), fold("acme")];
    let lines = [
        ("our ÖRNEKISIM notes", true),
        ("ornekisim", true),
        ("ACME Corp", true),
        ("an example line", false),
    ];
    let wrong: Vec<_> = lines
        .iter()
        .filter(|(line, hit)| word_hits("f", line, &words).is_empty() == *hit)
        .map(|(line, _)| *line)
        .collect();
    assert!(wrong.is_empty(), "misjudged: {wrong:?}");
    // The failure names the place, never the word.
    assert_eq!(word_hits("a.md", "x\nACME", &words), vec!["a.md:2"]);
}

/// The scan as a whole: a home folder outside the allowed list is found with
/// no variable set, the variable adds the word check, the report names places
/// only, and an unset or empty variable skips the word check instead of
/// failing or matching everything. Test lines are built at run time.
#[test]
fn leak_scan_end_to_end() {
    let home = |rest: &str| ["/ho", "me/", rest].concat();
    let secret = "Zebracorp";
    let files = vec![
        (
            "clean.md".to_string(),
            "fine\nBIN=".to_string() + &home("me/x"),
        ),
        (
            "home.md".to_string(),
            format!("ok\nsee {}\n", home("alice/notes")),
        ),
        (
            "word.md".to_string(),
            format!("a\nb\nthe {} plan\n", secret.to_uppercase()),
        ),
    ];
    // No variable: only the home-folder hit, and the word file passes.
    let none = parse_words(None);
    assert!(none.is_none());
    assert_eq!(scan(&files, none.as_deref()), vec!["home.md:2"]);
    // Empty or blank values are the same as unset, not "match everything".
    for raw in ["", " ", ",", " , ,"] {
        assert!(parse_words(Some(raw)).is_none(), "{raw:?}");
    }
    // With the word: both files, in order, as place names.
    let words = parse_words(Some(&format!(" {secret} , ,other")));
    assert_eq!(words.as_deref().map(<[String]>::len), Some(2));
    let hits = scan(&files, words.as_deref());
    assert_eq!(hits, vec!["home.md:2", "word.md:3"]);
    // The failure text carries the places and none of the matched text.
    let msg = failure(&hits);
    assert!(msg.contains("home.md:2") && msg.contains("word.md:3"));
    for leaked in [
        secret,
        &secret.to_lowercase(),
        &secret.to_uppercase(),
        "alice",
        "plan",
    ] {
        assert!(!msg.contains(leaked), "message repeats {leaked:?}");
    }
    // A clean tree passes even with the variable set.
    assert!(scan(&files[..1], words.as_deref()).is_empty());
}
