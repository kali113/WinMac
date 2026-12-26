// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
//! The launcher explains every switch from `tools/macos/launcher/data/switches.json`. This keeps that file complete:
//! a switch that a launch script or guide names must have an entry there. It runs with `cargo test -p xtask`.
//!
//! The file has one entry a line, so that a change to one switch is a one-line diff and this check needs no JSON
//! parser; the launcher's own test (`tools/macos/tests/CatalogueTests.swift`) reads it as JSON.

use std::collections::BTreeSet;

/// Where players meet a switch: the launch scripts, the 16 GB set and the guides.
const SOURCES: &[&str] = &[
    "tools/macos/repro-native.sh",
    "tools/macos/play-main-mac.sh",
    "tools/macos/rays.sh",
    "tools/macos/rays-compute.sh",
    "tools/macos/winmac.sh",
    "tools/macos/launcher/CommunityModel.swift",
    "tools/macos/sets/16gb.txt",
    "docs/tuning.md",
    "docs/macos.md",
    "docs/macos-arm64.md",
    "winmac.example.toml",
];
const CATALOGUE: &str = "tools/macos/launcher/data/switches.json";
const APP: &str = "tools/macos/launcher/Catalogue.swift";

/// Every `WINMAC_NAME` in a text. A name that ends in `_` stands for a group ("`WINMAC_X_*`") and is no switch.
fn names(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (at, _) in text.match_indices("WINMAC_") {
        if text[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let name: String =
            text[at..].chars().take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_').collect();
        if name.len() > "WINMAC_".len() && !name.ends_with('_') {
            found.insert(name);
        }
    }
    found
}

/// The `"key"` of each entry, in file order.
fn keys(catalogue: &str) -> Vec<String> {
    catalogue
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("{\"key\": \""))
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_named_switch_is_described() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    let listed = keys(&read(CATALOGUE));
    assert!(listed.is_sorted_by(|a, b| a < b), "{CATALOGUE}: keep the keys sorted, each once");
    let listed: BTreeSet<String> = listed.into_iter().collect();
    let missing: Vec<String> = SOURCES
        .iter()
        .flat_map(|path| names(&read(path)).into_iter().map(move |name| (name, path)))
        .filter(|(name, _)| !listed.contains(name))
        .map(|(name, path)| format!("{name} ({path})"))
        .collect();
    assert!(missing.is_empty(), "describe these switches in {CATALOGUE}: {}", missing.join(", "));
}

/// The words between quotes in `text`.
fn quoted(text: &str) -> BTreeSet<String> {
    text.split('"').skip(1).step_by(2).map(str::to_owned).collect()
}

/// The `status` words and the groups the app knows, from its source.
fn known(app: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let after = |start: &str, end: &str| {
        let from = app.find(start).unwrap_or_else(|| panic!("{APP}: no {start}")) + start.len();
        &app[from..from + app[from..].find(end).unwrap()]
    };
    // `case stable, optIn = "opt-in", ...`: a case without a word of its own is its name.
    let cases = after("enum Status: String, Codable, CaseIterable {", "var ").trim().trim_start_matches("case");
    let status = cases.split(',').map(|c| match c.split_once('=') {
        Some((_, word)) => word.trim().trim_matches('"').to_owned(),
        None => c.trim().trim_matches('`').to_owned(),
    });
    (status.collect(), quoted(after("static let groups = [", "]")))
}

/// What is wrong with the entries' `status` and `group`. One status the app does not know and it can't read the file at
/// all; a group it does not know shows on no page.
fn unknown(catalogue: &str, app: &str) -> Vec<String> {
    let (status, groups) = known(app);
    let field = |line: &str, name: &str| {
        let start = format!("\"{name}\": \"");
        line.find(&start).and_then(|at| line[at + start.len()..].split('"').next()).unwrap_or_default().to_owned()
    };
    let entries = catalogue.lines().filter(|line| line.trim_start().starts_with("{\"key\": \""));
    let mut wrong = Vec::new();
    for line in entries {
        for (name, known) in [("status", &status), ("group", &groups)] {
            let word = field(line, name);
            if !known.contains(&word) {
                wrong.push(format!("{}: {name} \"{word}\"", field(line, "key")));
            }
        }
    }
    wrong
}

#[test]
fn the_app_knows_every_status_and_group() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    let (catalogue, app) = (read(CATALOGUE), read(APP));
    let wrong = unknown(&catalogue, &app);
    assert!(wrong.is_empty(), "{CATALOGUE}: {APP} does not know {}", wrong.join(", "));

    let (status, groups) = known(&app);
    assert!(status.contains("stable") && status.contains("opt-in") && status.contains("internal"), "{status:?}");
    assert!(groups.contains("Picture") && groups.contains("Setup"), "{groups:?}");
    let entry = " {\"key\": \"WINMAC_A\", \"group\": \"Picture\", \"status\": \"opt-in\"},";
    assert_eq!(unknown(entry, &app), [""; 0]);
    let entry = " {\"key\": \"WINMAC_A\", \"group\": \"Pictures\", \"status\": \"experimental\"},";
    assert_eq!(unknown(entry, &app), ["WINMAC_A: status \"experimental\"", "WINMAC_A: group \"Pictures\""]);
}

#[test]
fn finds_whole_names_only() {
    let text = "d WINMAC_A 1; `WINMAC_B_*` MY_WINMAC_C \"WINMAC_D2=x\" WINMAC_";
    assert_eq!(names(text).into_iter().collect::<Vec<_>>(), ["WINMAC_A", "WINMAC_D2"]);
    assert_eq!(keys("[\n {\"key\": \"RAYS\", \"name\": \"x\"},\n]"), ["RAYS"]);
}
