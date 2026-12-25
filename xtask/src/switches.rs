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

#[test]
fn finds_whole_names_only() {
    let text = "d WINMAC_A 1; `WINMAC_B_*` MY_WINMAC_C \"WINMAC_D2=x\" WINMAC_";
    assert_eq!(names(text).into_iter().collect::<Vec<_>>(), ["WINMAC_A", "WINMAC_D2"]);
    assert_eq!(keys("[\n {\"key\": \"RAYS\", \"name\": \"x\"},\n]"), ["RAYS"]);
}
