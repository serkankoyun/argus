//! Hostile input for the intel summary: the document itself, the command
//! path from `ARGUS_INTEL_CMD`, and extreme numbers. Every case is a row in
//! one table per rule; synthetic values only.

use std::path::{Path, PathBuf};

use super::*;

const FIXTURE: &str = include_str!("../../../tests/fixtures/intel/summary-v1.json");

fn nested(depth: usize) -> Vec<u8> {
    let mut s = String::from(r#"{"v":1,"future":"#);
    s.push_str(&"[".repeat(depth));
    s.push_str(&"]".repeat(depth));
    s.push('}');
    s.into_bytes()
}

/// Documents an orchestrator would never print but a broken or hostile
/// command might. Result must be an error code or a bounded value, no panic.
#[test]
fn hostile_documents_give_a_code_or_a_bounded_value() {
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice(br#"{"v":1}"#);
    let deep_bomb = {
        let mut v = vec![b'['; 200_000];
        v.extend(vec![b']'; 200_000]);
        v
    };
    // (name, bytes, expected)
    let cases: Vec<(&str, Vec<u8>, Result<(), &str>)> =
        vec![
        ("empty", vec![], Err("bad-json")),
        ("blank", b"  \n ".to_vec(), Err("bad-json")),
        ("null", b"null".to_vec(), Err("bad-json")),
        ("string", br#""v""#.to_vec(), Err("bad-json")),
        ("trailing-garbage", br#"{"v":1} x"#.to_vec(), Err("bad-json")),
        ("two-documents", br#"{"v":1}{"v":1}"#.to_vec(), Err("bad-json")),
        // Nesting: the parser's depth limit answers with a code, no stack overflow.
        ("nest-50", nested(50), Ok(())),
        ("nest-500", nested(500), Err("bad-json")),
        ("nest-bomb", deep_bomb, Err("bad-json")),
        // BOM: not valid JSON, reported as a code.
        ("bom", bom, Err("bad-json")),
        // Broken UTF-8 anywhere is a code, never lossy text.
        (
            "bad-utf8-in-string",
            b"{\"v\":1,\"open\":[{\"id\":\"f-1\",\"subject\":\"a\xFFb\"}]}".to_vec(),
            Err("bad-json"),
        ),
        (
            "bad-utf8-outside",
            b"{\"v\":1}\xC3\x28".to_vec(),
            Err("bad-json"),
        ),
        (
            "truncated-utf8",
            b"{\"v\":1,\"x\":\"\xE2\x82".to_vec(),
            Err("bad-json"),
        ),
        (
            "lone-surrogate",
            br#"{"v":1,"x":"\ud800"}"#.to_vec(),
            Err("bad-json"),
        ),
        // Duplicate keys: the last one wins, and the version rule sees that one.
        ("dup-version-last-ok", br#"{"v":2,"v":1}"#.to_vec(), Ok(())),
        (
            "dup-version-last-bad",
            br#"{"v":1,"v":2}"#.to_vec(),
            Err("version"),
        ),
        (
            "dup-open-last-wins",
            br#"{"v":1,"open":[{"id":"f-1"},{"id":"f-2"}],"open":[{"id":"f-3"}]}"#.to_vec(),
            Ok(()),
        ),
        // Versions that look like 1 but are not the integer 1.
        ("v-float", br#"{"v":1.0}"#.to_vec(), Err("version")),
        ("v-exp", br#"{"v":1e0}"#.to_vec(), Err("version")),
        ("v-neg", br#"{"v":-1}"#.to_vec(), Err("version")),
        ("v-huge", br#"{"v":18446744073709551616}"#.to_vec(), Err("version")),
        ("v-null", br#"{"v":null}"#.to_vec(), Err("version")),
        // Numbers: out of range degrade, they do not abort or wrap.
        (
            "count-u64-overflow",
            br#"{"v":1,"digest":{"openCount":18446744073709551616},"inbox":{"open":-5}}"#.to_vec(),
            Ok(()),
        ),
        (
            "count-u64-max",
            br#"{"v":1,"digest":{"openCount":18446744073709551615}}"#.to_vec(),
            Ok(()),
        ),
        (
            "time-i64-max",
            br#"{"v":1,"generatedAt":9223372036854775807,"freshness":{"at":9223372036854775807}}"#
                .to_vec(),
            Ok(()),
        ),
        (
            "time-negative",
            br#"{"v":1,"generatedAt":-9223372036854775808,"freshness":{"at":-1}}"#.to_vec(),
            Ok(()),
        ),
        (
            "kpi-float-extreme",
            br#"{"v":1,"digest":{"k1":{"value":1.7976931348623157e308,"target":-1e308}}}"#.to_vec(),
            Ok(()),
        ),
        (
            "float-out-of-range",
            br#"{"v":1,"digest":{"k1":{"value":1e999}}}"#.to_vec(),
            Err("bad-json"),
        ),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .filter(|(_, bytes, want)| match (parse(bytes), want) {
            (Ok(_), Ok(())) => false,
            (Err(got), Err(code)) => got != *code,
            _ => true,
        })
        .map(|(n, _, _)| *n)
        .collect();
    assert!(wrong.is_empty(), "cases {wrong:?}");
    // Positive evidence that the Ok rows reached the lists, not an empty parse.
    let last =
        parse(br#"{"v":1,"open":[{"id":"f-1"},{"id":"f-2"}],"open":[{"id":"f-3"}]}"#).unwrap();
    assert_eq!(
        last.open.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
        ["f-3"]
    );
    let max = parse(br#"{"v":1,"digest":{"openCount":18446744073709551615}}"#).unwrap();
    assert_eq!(max.digest.open_count, Some(u64::MAX));
    let over = parse(br#"{"v":1,"digest":{"openCount":18446744073709551616}}"#).unwrap();
    assert_eq!(over.digest.open_count, None);
}

/// Extreme times and numbers must not overflow the arithmetic that reads them.
#[test]
fn extreme_numbers_do_not_overflow_the_staleness_and_alarm_rules() {
    let now: Millis = 1_800_000_000_000;
    let times = [i64::MIN, -1, 0, 1, now, now + 1, i64::MAX];
    for t in times {
        for f in times {
            let i = Intel {
                generated_at: t,
                freshness: Freshness {
                    at: f,
                    ..Default::default()
                },
                alarms: vec![IntelAlarm {
                    at: t,
                    severity: Severity::Critical,
                    ..Default::default()
                }],
                ..Default::default()
            };
            // Only that these return: no arithmetic panic in a debug build.
            let _ = is_stale(&i, now);
            let _ = critical_alarms(&i, now);
        }
    }
    // Missing and non-positive marks are never "fresh".
    let none = Intel::default();
    assert!(is_stale(&none, now));
    // A normal mark is fresh, so the rows above are not all "stale".
    let fresh = Intel {
        freshness: Freshness {
            at: now - 1000,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(!is_stale(&fresh, now));
}

/// Text fields of a hostile but valid document are bounded and clean even for
/// forms the main test does not use: numbers as text, nested objects, huge
/// strings.
#[test]
fn odd_field_types_and_huge_text_stay_bounded() {
    let big = "w".repeat(1_000_000);
    let doc = serde_json::json!({
        "v": 1,
        "open": [
            {"id": "f-1", "subject": big, "project": 12345, "rule": {"a": 1}, "severity": ["kritik"]},
            {"id": 7, "subject": "numeric id"},
            {"id": "f-2", "subject": null, "count": -3, "muted": "yes"},
        ],
        "radar": {"sources": [1, 2.5, null, {"x": 1}, big], "items": [
            {"id": "r-1", "topics": [big, 5, [1]], "relevance": "high"}
        ]},
    });
    let i = parse(doc.to_string().as_bytes()).unwrap();
    // The numeric id is a valid id once written as text; objects and arrays are not.
    let ids: Vec<_> = i.open.iter().map(|f| f.id.as_str()).collect();
    assert!(
        ids.contains(&"f-1") && ids.contains(&"f-2") && ids.contains(&"7"),
        "{ids:?}"
    );
    assert!(i.open.iter().all(|f| f.subject.chars().count() <= MAX_TEXT));
    assert!(i
        .open
        .iter()
        .all(|f| f.project.chars().count() <= MAX_LABEL));
    let f1 = i.open.iter().find(|f| f.id == "f-1").unwrap();
    assert_eq!(f1.rule, "");
    assert_eq!(f1.project, "12345");
    assert!(i.radar.sources.len() <= MAX_TAGS);
    assert!(i
        .radar
        .sources
        .iter()
        .all(|s| s.chars().count() <= MAX_LABEL));
    assert!(i.radar.items[0]
        .topics
        .iter()
        .all(|t| t.chars().count() <= 24));
    assert_eq!(i.radar.items[0].relevance, None);
}

// ---------------------------------------------------------------------------
// `ARGUS_INTEL_CMD`

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("argus-attack-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn only_cmd(p: &Path) -> Result<Option<IntelCommand>, &'static str> {
    find_command(&|k| (k == CMD_VAR).then(|| p.as_os_str().to_owned()))
}

/// Paths the variable may hold: only an absolute path to a regular file runs,
/// and it runs as one program name, never through a shell.
#[cfg(unix)]
#[test]
fn command_variable_attacks() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let root = dir("cmd");
    let script = |rel: &str, body: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    let ok_body = "#!/bin/sh\nprintf '{\"v\":1}'\n";
    let canary = root.join("PWNED");
    let real = script("real/tool", ok_body);
    let spaced = script("my dir/the tool", ok_body);
    let semi = script("semi/a;touch PWNED", ok_body);
    let subst = script("subst/$(touch PWNED)`touch PWNED`", ok_body);
    let dashed = script("dash/-rf", ok_body);
    let dir_only = root.join("real");
    std::fs::create_dir_all(root.join("emptydir")).unwrap();
    symlink(&real, root.join("link-to-file")).unwrap();
    symlink(&dir_only, root.join("link-to-dir")).unwrap();
    symlink(root.join("gone"), root.join("dangling")).unwrap();
    symlink(root.join("loop-b"), root.join("loop-a")).unwrap();
    symlink(root.join("loop-a"), root.join("loop-b")).unwrap();
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap();

    let rejected = [
        ("relative", PathBuf::from("real/tool")),
        ("dot-relative", PathBuf::from("./real/tool")),
        ("parent-relative", PathBuf::from("../real/tool")),
        ("bare-name", PathBuf::from("orchestra")),
        ("tilde", PathBuf::from("~/real/tool")),
        ("directory", dir_only.clone()),
        ("empty-directory", root.join("emptydir")),
        ("symlink-to-directory", root.join("link-to-dir")),
        ("dangling-symlink", root.join("dangling")),
        ("symlink-loop", root.join("loop-a")),
        ("missing", root.join("nope")),
        (
            "trailing-slash-file",
            PathBuf::from(format!("{}/", real.display())),
        ),
        ("root", PathBuf::from("/")),
    ];
    let wrong: Vec<_> = rejected
        .iter()
        .filter(|(_, p)| only_cmd(p) != Err("cmd-invalid"))
        .map(|(n, _)| *n)
        .collect();
    assert!(wrong.is_empty(), "not rejected: {wrong:?}");

    // Accepted as one program, at its real location, with the fixed argv.
    let accepted = [
        ("plain", real.clone()),
        ("symlink-to-file", root.join("link-to-file")),
        ("spaces", spaced),
        ("semicolon", semi),
        ("substitution", subst),
        ("leading-dash-name", dashed),
    ];
    let runner = CommandRunner::default();
    for (name, p) in &accepted {
        let cmd = only_cmd(p)
            .unwrap()
            .unwrap_or_else(|| panic!("{name}: none"));
        assert_eq!(cmd.program, canon(p), "{name}");
        assert!(cmd.prefix.is_empty(), "{name}");
        assert_eq!(cmd.argv(), ["intel", "summary", "--json"], "{name}");
        // The command really ran (output came back), and nothing in the path
        // was taken as shell syntax.
        assert_eq!(runner.run(&cmd), Ok(b"{\"v\":1}".to_vec()), "{name}");
    }
    assert!(!canary.exists(), "a path was run as shell syntax");
    // A symlink runs at its target, so a later swap of the link is not followed.
    assert_eq!(
        only_cmd(&root.join("link-to-file"))
            .unwrap()
            .unwrap()
            .program,
        canon(&real)
    );
    // A script with an odd extension is not sent through node; `.MJS` is, and
    // a name that only contains the extension is not.
    let node_dir = dir("cmd-node");
    let node = node_dir.join("node");
    std::fs::write(&node, "x").unwrap();
    let js = script("js/Tool.MJS", ok_body);
    let sneaky = script("js/tool.mjs;x", ok_body);
    let with_node = |p: &Path| {
        find_command(&|k| match k {
            CMD_VAR => Some(p.as_os_str().to_owned()),
            "PATH" => Some(node_dir.as_os_str().to_owned()),
            _ => None,
        })
    };
    let via = with_node(&js).unwrap().unwrap();
    assert_eq!((via.program, via.prefix), (node.clone(), vec![canon(&js)]));
    let direct = with_node(&sneaky).unwrap().unwrap();
    assert_eq!(direct.program, canon(&sneaky));
    assert!(direct.prefix.is_empty());
    // An empty value means "not set": it falls through to the normal search.
    assert_eq!(only_cmd(Path::new("")), Ok(None));
    // A file that is not executable fails to start with a code only.
    let plain = root.join("data.txt");
    std::fs::write(&plain, "not a program").unwrap();
    let cmd = only_cmd(&plain).unwrap().unwrap();
    assert_eq!(runner.run(&cmd), Err("spawn"));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&node_dir);
}

/// One id rule for every list: only the strict pattern survives, in open
/// findings, decisions, readiness checks and radar items alike.
#[test]
fn invalid_ids_are_dropped_in_every_list() {
    let too_long = "a".repeat(65);
    let longest = "b".repeat(64);
    let bad = [
        too_long.as_str(),
        "",
        "-lead",
        ".dot",
        "has space",
        "a/b",
        "a;b",
        "a\u{1b}b",
        "ıd",
        "１２",
        "tab\tid",
        "nl\nid",
        "a\u{0}b",
    ];
    let good = ["R0", "f-12", "rule.name:v2", longest.as_str()];
    let ids: Vec<serde_json::Value> = bad.iter().chain(good.iter()).map(|s| (*s).into()).collect();
    let objs = |key: &str| -> serde_json::Value {
        ids.iter()
            .map(|id| serde_json::json!({ key: id }))
            .collect()
    };
    let objs_id = objs("id");
    let doc = serde_json::json!({
        "v": 1,
        "open": objs_id,
        "digest": {"decisions": objs_id},
        "readiness": objs_id,
        "radar": {"items": objs_id},
    });
    let i = parse(doc.to_string().as_bytes()).unwrap();
    let want: Vec<&str> = good.to_vec();
    fn kept(mut v: Vec<&str>) -> Vec<&str> {
        v.sort_unstable();
        v
    }
    let mut want_sorted = want.clone();
    want_sorted.sort_unstable();
    let lists = [
        ("open", kept(i.open.iter().map(|f| f.id.as_str()).collect())),
        (
            "decisions",
            kept(i.digest.decisions.iter().map(|d| d.id.as_str()).collect()),
        ),
        (
            "readiness",
            kept(i.readiness.iter().map(|r| r.id.as_str()).collect()),
        ),
        (
            "radar",
            kept(i.radar.items.iter().map(|r| r.id.as_str()).collect()),
        ),
    ];
    let wrong: Vec<_> = lists
        .iter()
        .filter(|(_, got)| *got != want_sorted)
        .map(|(n, got)| format!("{n}: {got:?}"))
        .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
    // Counted: four lists, each lost all of its bad ids.
    assert_eq!(i.dropped as usize, 4 * bad.len());
}
