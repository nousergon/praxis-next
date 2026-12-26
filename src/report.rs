//! Reads which tests passed from a `JUnit` report, the form that test runners of every language can write.

use std::collections::{BTreeMap, BTreeSet};

/// The tests that passed. One that was skipped did not.
pub fn passed(text: &str) -> BTreeSet<String> {
    let tests = without(text, &["failure", "error", "skipped"]).into_iter();
    tests.filter_map(|(name, passed)| passed.then_some(name)).collect()
}

/// The tests that failed.
pub fn failed(text: &str) -> BTreeSet<String> {
    let tests = without(text, &["failure", "error"]).into_iter();
    tests.filter_map(|(name, sound)| (!sound).then_some(name)).collect()
}

/// Each test's name, and whether it has none of these marks. Empty if this is no report.
fn without(text: &str, marks: &[&str]) -> BTreeMap<String, bool> {
    let mut tests = BTreeMap::new();
    let Ok(report) = roxmltree::Document::parse(text) else {
        return tests;
    };
    for test in report.descendants().filter(|node| node.has_tag_name("testcase")) {
        let of = |name| test.attribute(name).unwrap_or_default();
        let clean = !test.children().any(|node| marks.contains(&node.tag_name().name()));
        // Two can share a name. Then both have to pass.
        *tests
            .entry(format!("{} {}", of("classname"), of("name")))
            .or_insert(true) &= clean;
    }
    tests
}
