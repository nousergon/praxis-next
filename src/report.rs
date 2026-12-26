//! Reads how each test ended from a `JUnit` report, the form that test runners of every language can write.

use std::collections::{BTreeMap, BTreeSet};

/// The tests that passed. One that was skipped did not.
pub fn passed(text: &str) -> BTreeSet<String> {
    let tests = marked(text, &["failure", "error", "skipped"]).into_iter();
    tests
        .filter_map(|(name, (marked, _))| (!marked).then_some(name))
        .collect()
}

/// The tests that failed, each with the file it is in, as far as the report says.
pub fn failed(text: &str) -> BTreeMap<String, String> {
    let tests = marked(text, &["failure", "error"]).into_iter();
    tests
        .filter_map(|(name, (marked, file))| marked.then_some((name, file)))
        .collect()
}

/// Each test's name, whether it has one of these marks, and its file. Empty if this is no report.
fn marked(text: &str, marks: &[&str]) -> BTreeMap<String, (bool, String)> {
    let mut tests = BTreeMap::new();
    let Ok(report) = roxmltree::Document::parse(text) else {
        return tests;
    };
    for test in report.descendants().filter(|node| node.has_tag_name("testcase")) {
        let of = |name| test.attribute(name).unwrap_or_default();
        // Runners that name no file put it in the class.
        let file = test.attribute("file").unwrap_or(of("classname"));
        // Two can share a name. Then one mark counts for both.
        let known = tests.entry(format!("{} {}", of("classname"), of("name")));
        known.or_insert((false, file.to_owned())).0 |=
            test.children().any(|node| marks.contains(&node.tag_name().name()));
    }
    tests
}
