//! What an issue's text says in a form that can be checked without a model.

/// How a writer says that it left a listed file as it is, before the file's name and the reason.
pub const UNCHANGED: &str = "UNCHANGED:";

/// The files under the heading "Files": the first name in backquotes on each line.
pub fn files(body: &str) -> Vec<&str> {
    let lines = section(body, |title| title == "files").into_iter().flatten();
    lines
        .filter_map(|line| quoted(line).next())
        .filter(|name| !name.contains(char::is_whitespace))
        .collect()
}

/// The listed files that a draft left alone, although its writer's answer doesn't say why.
pub fn left_alone<'a>(listed: &[&'a str], touched: impl Fn(&str) -> bool, answer: &str) -> Vec<&'a str> {
    let said = |file: &str| {
        let mut lines = answer.lines().filter_map(|line| line.trim().strip_prefix(UNCHANGED));
        lines.any(|line| {
            let line = line.trim().trim_start_matches('`');
            line.strip_prefix(file)
                .is_some_and(|why| why.chars().any(char::is_alphabetic) && !why.starts_with(char::is_alphanumeric))
        })
    };
    let left = listed.iter().filter(|file| !touched(file) && !said(file));
    left.copied().collect()
}

/// The tests that "Acceptance" names as `file::test`: each one's file, and its own name.
pub fn tests(body: &str) -> Vec<(&str, &str)> {
    let lines = section(body, |title| title.contains("acceptance"))
        .into_iter()
        .flatten();
    lines
        .flat_map(quoted)
        .flat_map(str::split_whitespace)
        .filter_map(|word| {
            let (file, name) = word.split_once("::")?;
            // A test's parameters follow its name in brackets.
            let name = name.split('[').next()?.rsplit("::").next()?;
            (file.contains('.') && !name.is_empty()).then_some((file, name))
        })
        .collect()
}

/// The lines after the first heading that fits, up to the next one.
pub(crate) fn section(body: &str, fits: impl Fn(&str) -> bool) -> Option<impl Iterator<Item = &str>> {
    let mut lines = body.lines().map(str::trim);
    lines.find(|line| line.starts_with('#') && fits(line.trim_matches(['#', ' ', ':']).to_lowercase().as_str()))?;
    Some(lines.take_while(|line| !line.starts_with('#')))
}

fn quoted(line: &str) -> impl Iterator<Item = &str> {
    line.split('`').skip(1).step_by(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISSUE: &str = "Do it in `src/z.py`\n\n## Files\n- `src/a.py` with `b`\n- `src/ab.py`\n- `src/c d`\n\n\
        ### Acceptance\n1. `pytest -q tests/test_a.py::Kind::test_one[x-1] tests/test_b.py` passes, not `std::fs`\n";

    #[test]
    fn a_draft_that_does_half_of_the_issue_passes() {
        let listed = files(ISSUE);
        assert_eq!(listed, ["src/a.py", "src/ab.py"]);
        let left = |touched: &str, answer: &str| left_alone(&listed, |file| file == touched, answer);
        assert_eq!(left("src/a.py", "Done"), ["src/ab.py"]);
        assert_eq!(left("", "x\nUNCHANGED: `src/ab.py`, it does so already"), ["src/a.py"]);
        assert_eq!(left("src/a.py", "UNCHANGED: src/ab.py"), ["src/ab.py"], "no reason");
        assert!(files("Please").is_empty());
    }

    #[test]
    fn a_test_that_the_issue_asks_for_was_never_written() {
        assert_eq!(tests(ISSUE), [("tests/test_a.py", "test_one")]);
    }
}
