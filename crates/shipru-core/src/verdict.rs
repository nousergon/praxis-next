use serde::{Deserialize, Serialize};

/// A defect a reviewer found, exact enough to act on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub file: String,
    pub line: u32,
    pub problem: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail { findings: Vec<Finding> },
}

impl Verdict {
    /// The form a reviewer is told to answer in.
    pub const FORM: &str = r#"End your answer with exactly one line of JSON and nothing after it. If the change is good:
{"verdict":"pass"}
If it has a defect, name every one with its file and the line in the new code:
{"verdict":"fail","findings":[{"file":"src/a.py","line":12,"problem":"What goes wrong, and when"}]}"#;

    /// Reads the last verdict in an answer. `None` if there is none in the right form.
    pub fn find(answer: &str) -> Option<Self> {
        let starts = answer.rmatch_indices('{').map(|(at, _)| &answer[at..]);
        starts
            .filter_map(|text| serde_json::Deserializer::from_str(text).into_iter().next())
            .find_map(Result::ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_verdict_missed_because_of_the_words_around_it() {
        let fail = r#"I read {the} code.
```json
{"verdict": "fail", "findings": [
  {"file": "a.rs", "line": 3, "problem": "drops the last {item}"}
]}
```
"#;
        let finding = Finding {
            file: "a.rs".into(),
            line: 3,
            problem: "drops the last {item}".into(),
        };
        assert_eq!(
            Verdict::find(fail),
            Some(Verdict::Fail {
                findings: vec![finding]
            })
        );
        assert_eq!(Verdict::find("Fine.\n{\"verdict\":\"pass\"}"), Some(Verdict::Pass));
    }

    #[test]
    fn a_vague_answer_taken_for_a_verdict() {
        for vague in [
            "Looks good to me",
            r#"{"verdict":"maybe"}"#,
            r#"{"verdict":"fail"}"#,
            r#"{"verdict":"fail","findings":[{"problem":"unclear"}]}"#,
        ] {
            assert_eq!(Verdict::find(vague), None, "{vague}");
        }
    }
}
