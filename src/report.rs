//! Reads which tests passed from a `JUnit` report, the form that test runners of every language can write.

use std::collections::BTreeMap;

/// Each test's name, and whether it passed. A test that was skipped did not. `None` if this is no report.
pub fn read(text: &str) -> Option<BTreeMap<String, bool>> {
    let report = roxmltree::Document::parse(text).ok()?;
    let mut tests = BTreeMap::new();
    for test in report.descendants().filter(|node| node.has_tag_name("testcase")) {
        let of = |name| test.attribute(name).unwrap_or_default();
        let bad = |tag: &str| ["failure", "error", "skipped"].contains(&tag);
        let passed = !test.children().any(|node| bad(node.tag_name().name()));
        // Two can share a name. Then both have to pass.
        *tests
            .entry(format!("{} {}", of("classname"), of("name")))
            .or_insert(true) &= passed;
    }
    Some(tests)
}
