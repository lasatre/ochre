//! ACP form elicitations as questions (T3's `elicitationForm.ts` and the OpenCode, Droid and OMP
//! form flavors): an agent asks with a JSON schema; the user answers in Ochre's question card;
//! the answers go back as the form's content.

use std::collections::BTreeMap;

use ochre_core::{Question, QuestionOption};
use serde_json::{Map, Value, json};

/// Whose form conventions an agent follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormFlavor {
    #[default]
    Generic,
    /// `question_N` with an `other` choice and `question_N_other` for typed answers.
    Droid,
    /// `qN` with its question in `title`, its header in `description`, and `qN__other`.
    Omp,
    /// Antigravity's `ask_question`: `qN` with its question in `title` and `qN_other` for typed
    /// answers, multi-select included.
    Antigravity,
}

#[derive(Clone, Debug, PartialEq)]
enum Field {
    /// (label, value) choices; `other` names the companion text field.
    Choice {
        options: Vec<(String, Value)>,
        other: Option<String>,
    },
    Multi {
        options: Vec<(String, Value)>,
        other: Option<String>,
        /// The fewest and most choices the agent takes.
        count: (usize, usize),
    },
    Text,
    Bool,
    Number {
        integer: bool,
    },
}

/// One question of a form, and how its answer fills the content.
#[derive(Clone, Debug, PartialEq)]
pub struct FormQuestion {
    pub field: String,
    pub required: bool,
    field_kind: Field,
    pub question: Question,
}

/// Keys in their written order of numbers: `q2` before `q10`.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |s: &str| {
        let digits: String = s.chars().rev().take_while(char::is_ascii_digit).collect();
        let n: u64 = digits
            .chars()
            .rev()
            .collect::<String>()
            .parse()
            .unwrap_or(0);
        (s[..s.len() - digits.len()].to_owned(), n)
    };
    split(a).cmp(&split(b)).then(a.cmp(b))
}

fn choices(schema: &Value) -> Vec<(String, Value)> {
    let shown = |v: &Value| match v.as_str() {
        Some(text) if !text.trim().is_empty() => text.to_owned(),
        // An empty choice shows as a pair of quotes.
        _ => v.to_string(),
    };
    if let Some(one_of) = schema["oneOf"].as_array().or(schema["anyOf"].as_array()) {
        return distinct(
            one_of
                .iter()
                .filter_map(|o| {
                    let value = o.get("const")?.clone();
                    let title = o["title"].as_str().filter(|t| !t.trim().is_empty());
                    let label = title.map_or_else(|| shown(&value), str::to_owned);
                    Some((label, value))
                })
                .collect(),
        );
    }
    distinct(
        schema["enum"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| (shown(v), v.clone()))
            .collect(),
    )
}

/// T3's `distinctLabels`: an answer names its choice by label, so choices that share one show
/// their values; every choice does when that still leaves two alike.
fn distinct(options: Vec<(String, Value)>) -> Vec<(String, Value)> {
    let unique = |options: &[(String, Value)]| {
        let labels: std::collections::HashSet<&str> =
            options.iter().map(|(label, _)| label.as_str()).collect();
        labels.len() == options.len()
    };
    if unique(&options) {
        return options;
    }
    let by_value = |(_, value): &(String, Value)| (value.to_string(), value.clone());
    let relabeled: Vec<_> = options
        .iter()
        .map(|option| {
            if options.iter().filter(|o| o.0 == option.0).count() > 1 {
                by_value(option)
            } else {
                option.clone()
            }
        })
        .collect();
    if unique(&relabeled) {
        relabeled
    } else {
        options.iter().map(by_value).collect()
    }
}

/// The choices and the typed answers in a multi-select's answer, which joins them with ", ". A
/// label may hold a comma of its own.
fn picks<'a>(answer: &'a str, options: &[(String, Value)]) -> (Vec<Value>, Vec<&'a str>) {
    let (mut picked, mut typed) = (vec![], vec![]);
    let mut rest = answer;
    while !rest.is_empty() {
        let found = options
            .iter()
            .filter(|(label, _)| {
                rest.strip_prefix(label.as_str())
                    .is_some_and(|after| after.is_empty() || after.starts_with(", "))
            })
            .max_by_key(|(label, _)| label.len());
        let taken = match found {
            Some((label, value)) => {
                if !picked.contains(value) {
                    picked.push(value.clone());
                }
                label.len()
            }
            None => {
                let end = rest.find(", ").unwrap_or(rest.len());
                typed.push(&rest[..end]);
                end
            }
        };
        rest = &rest[taken..];
        rest = rest.strip_prefix(", ").unwrap_or(rest);
    }
    (picked, typed)
}

/// The questions of a form request, or `None` when it cannot be shown (T3 declines those).
pub fn parse(params: &Value, flavor: FormFlavor) -> Option<Vec<FormQuestion>> {
    let schema = &params["requestedSchema"];
    let props: &Map<String, Value> = schema["properties"].as_object()?;
    let required: Vec<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let message = params["message"].as_str().unwrap_or_default();
    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort_by(|a, b| natural(a, b));
    let companion = |key: &str| {
        ["__other", "_other", "_custom"]
            .iter()
            .map(|suffix| format!("{key}{suffix}"))
            .find(|k| props.get(k).is_some_and(|p| p["type"] == "string"))
    };
    let companions: Vec<String> = keys.iter().filter_map(|k| companion(k)).collect();
    let mut out = vec![];
    for (n, key) in keys.iter().enumerate() {
        if companions.contains(key) {
            continue;
        }
        let p = &props[key.as_str()];
        let kind = match p["type"].as_str() {
            Some("string") => {
                let mut options = choices(p);
                if flavor == FormFlavor::Droid {
                    options.retain(|(_, v)| v != "other");
                }
                if options.is_empty() {
                    Field::Text
                } else {
                    Field::Choice {
                        options,
                        other: companion(key),
                    }
                }
            }
            Some("array") => {
                let options = choices(&p["items"]);
                if options.is_empty() {
                    return None;
                }
                let limit = |key: &str| p[key].as_u64().map(|n| n as usize);
                let count = (
                    limit("minItems").unwrap_or(0),
                    limit("maxItems").unwrap_or(usize::MAX),
                );
                if count.1 == 0 || count.0 > count.1.min(options.len()) {
                    return None;
                }
                Field::Multi {
                    options,
                    other: companion(key).filter(|_| flavor == FormFlavor::Antigravity),
                    count,
                }
            }
            Some("boolean") => Field::Bool,
            Some("number") => Field::Number { integer: false },
            Some("integer") => Field::Number { integer: true },
            _ => return None,
        };
        let title = p["title"].as_str();
        let description = p["description"].as_str();
        let (header, question) = match flavor {
            FormFlavor::Omp => (
                description.map_or_else(|| format!("Question {}", n + 1), str::to_owned),
                title.unwrap_or(message).to_owned(),
            ),
            FormFlavor::Antigravity => (
                format!("Question {}", out.len() + 1),
                title.unwrap_or(message).to_owned(),
            ),
            _ => (
                title.map_or_else(|| format!("Question {}", n + 1), str::to_owned),
                description.or(title).unwrap_or(message).to_owned(),
            ),
        };
        let options = match &kind {
            Field::Choice { options, .. } | Field::Multi { options, .. } => options
                .iter()
                .map(|(label, _)| QuestionOption {
                    label: label.clone(),
                    description: String::new(),
                })
                .collect(),
            Field::Bool => ["true", "false"]
                .iter()
                .map(|l| QuestionOption {
                    label: (*l).into(),
                    description: String::new(),
                })
                .collect(),
            _ => vec![],
        };
        out.push(FormQuestion {
            field: (*key).clone(),
            required: required.contains(&key.as_str()),
            question: Question {
                question,
                header,
                options,
                multi_select: matches!(kind, Field::Multi { .. }),
                initial_answer: None,
                // A typed answer may stand in where the form has a field for it.
                min_selections: match &kind {
                    Field::Multi {
                        other: None, count, ..
                    } if count.0 > 1 => u32::try_from(count.0).ok(),
                    _ => None,
                },
            },
            field_kind: kind,
        });
    }
    (!out.is_empty()).then_some(out)
}

/// The form content for the user's answers (question text -> answer), or `None` to cancel: a
/// required question left blank, or typed text where only listed choices fit.
pub fn content(
    questions: &[FormQuestion],
    answers: &BTreeMap<String, String>,
    flavor: FormFlavor,
) -> Option<Value> {
    let mut content = Map::new();
    for q in questions {
        let answer = answers
            .get(&q.question.question)
            .map(|a| a.trim().to_owned())
            .unwrap_or_default();
        if answer.is_empty() {
            if q.required {
                return None;
            }
            continue;
        }
        match &q.field_kind {
            Field::Choice { options, other } => {
                match options.iter().find(|(label, _)| *label == answer) {
                    Some((_, value)) => {
                        content.insert(q.field.clone(), value.clone());
                    }
                    None => {
                        let other = other.as_ref()?;
                        if flavor == FormFlavor::Droid {
                            content.insert(q.field.clone(), json!("other"));
                        }
                        content.insert(other.clone(), json!(answer));
                    }
                }
            }
            Field::Multi {
                options,
                other,
                count,
            } => {
                let (picked, typed) = picks(&answer, options);
                match other {
                    // Typed answers go to the text field; the choices stay.
                    Some(other) => {
                        if !picked.is_empty() {
                            content.insert(q.field.clone(), Value::Array(picked));
                        }
                        if !typed.is_empty() {
                            content.insert(
                                other.clone(),
                                json!(typed.join(
                                    "
"
                                )),
                            );
                        }
                    }
                    None => {
                        if picked.is_empty() || !(count.0..=count.1).contains(&picked.len()) {
                            return None;
                        }
                        content.insert(q.field.clone(), Value::Array(picked));
                    }
                }
            }
            Field::Text => {
                content.insert(q.field.clone(), json!(answer));
            }
            Field::Bool => {
                content.insert(q.field.clone(), json!(answer == "true"));
            }
            Field::Number { integer } => {
                let v = if *integer {
                    answer.parse::<i64>().ok().map(Value::from)
                } else {
                    answer.parse::<f64>().ok().map(Value::from)
                }?;
                content.insert(q.field.clone(), v);
            }
        }
    }
    // Antigravity takes no answers at all as cancelling.
    if flavor == FormFlavor::Antigravity && content.is_empty() {
        return None;
    }
    Some(Value::Object(content))
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn opencode_forms_take_a_choice_or_a_typed_answer() {
        let params = json!({ "mode": "form", "message": "Pick", "requestedSchema": {
            "properties": {
                "q1": { "type": "string", "title": "Database", "description": "Which database?",
                        "oneOf": [{ "const": "pg", "title": "Postgres" }, { "const": "sqlite", "title": "SQLite" }] },
                "q1_custom": { "type": "string", "description": "Type your own answer" },
                "q2": { "type": "boolean", "title": "Migrate" }
            },
            "required": ["q1"]
        } });
        let qs = parse(&params, FormFlavor::Generic).unwrap();
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].question.question, "Which database?");
        assert_eq!(qs[0].question.header, "Database");
        let answers = BTreeMap::from([
            ("Which database?".to_owned(), "Postgres".to_owned()),
            ("Migrate".to_owned(), "true".to_owned()),
        ]);
        assert_eq!(
            content(&qs, &answers, FormFlavor::Generic),
            Some(json!({ "q1": "pg", "q2": true }))
        );
        let typed = BTreeMap::from([("Which database?".to_owned(), "MySQL".to_owned())]);
        assert_eq!(
            content(&qs, &typed, FormFlavor::Generic),
            Some(json!({ "q1_custom": "MySQL" }))
        );
        assert_eq!(content(&qs, &BTreeMap::new(), FormFlavor::Generic), None);
    }

    #[test]
    fn antigravity_forms_in_number_order_with_typed_answers() {
        let form = json!({ "mode": "form", "message": "The agent has 3 questions.", "requestedSchema": { "properties": {
            "q1": { "type": "string", "title": "Which target?", "oneOf": [{ "const": "1", "title": "staging" }, { "const": "2", "title": "production" }] },
            "q1_other": { "type": "string", "title": "Other", "description": "Optional free-form answer" },
            "q10": { "type": "string", "title": "Ship it?", "oneOf": [{ "const": "1", "title": "Yes" }] },
            "q10_other": { "type": "string", "title": "Other" },
            "q2": { "type": "array", "title": "Which stages?", "items": { "anyOf": [{ "const": "1", "title": "Types" }, { "const": "2", "title": "Tests" }] } },
            "q2_other": { "type": "string", "title": "Other" }
        } } });
        let qs = parse(&form, FormFlavor::Antigravity).unwrap();
        let shown: Vec<_> = qs
            .iter()
            .map(|q| (q.question.header.as_str(), q.question.question.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Question 1", "Which target?"),
                ("Question 2", "Which stages?"),
                ("Question 3", "Ship it?")
            ]
        );
        let answers = BTreeMap::from([
            ("Which target?".to_owned(), "Use canary".to_owned()),
            ("Which stages?".to_owned(), "Types, Tests, Lint".to_owned()),
            ("Ship it?".to_owned(), "Yes".to_owned()),
        ]);
        assert_eq!(
            content(&qs, &answers, FormFlavor::Antigravity),
            Some(
                json!({ "q1_other": "Use canary", "q2": ["1", "2"], "q2_other": "Lint", "q10": "1" })
            )
        );
        assert_eq!(
            content(&qs, &BTreeMap::new(), FormFlavor::Antigravity),
            None
        );
    }

    #[test]
    fn droid_and_omp_conventions() {
        let droid = json!({ "requestedSchema": { "properties": {
            "question_1": { "type": "string", "title": "Scope", "description": "How far?",
                "oneOf": [{ "const": "option_1", "title": "Small" }, { "const": "other", "title": "Other" }] },
            "question_1_other": { "type": "string" }
        }, "required": ["question_1"] } });
        let qs = parse(&droid, FormFlavor::Droid).unwrap();
        assert_eq!(qs[0].question.options.len(), 1);
        let typed = BTreeMap::from([("How far?".to_owned(), "Everything".to_owned())]);
        assert_eq!(
            content(&qs, &typed, FormFlavor::Droid),
            Some(json!({ "question_1": "other", "question_1_other": "Everything" }))
        );
        let omp = json!({ "requestedSchema": { "properties": {
            "q1": { "type": "string", "title": "Ship it?", "description": "Release",
                    "oneOf": [{ "const": "yes", "title": "Yes" }] },
            "q1__other": { "type": "string", "title": "Other (type your own)" }
        } } });
        let qs = parse(&omp, FormFlavor::Omp).unwrap();
        assert_eq!(
            (
                qs[0].question.header.as_str(),
                qs[0].question.question.as_str()
            ),
            ("Release", "Ship it?")
        );
    }

    fn one(field: Value) -> Vec<FormQuestion> {
        let params = json!({ "message": "Pick", "requestedSchema": { "properties": { "q": field }, "required": ["q"] } });
        parse(&params, FormFlavor::Generic).unwrap()
    }

    fn pick(qs: &[FormQuestion], label: &str) -> Option<Value> {
        let answers = BTreeMap::from([(qs[0].question.question.clone(), label.to_owned())]);
        content(qs, &answers, FormFlavor::Generic)
    }

    fn labels(qs: &[FormQuestion]) -> Vec<&str> {
        qs[0]
            .question
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect()
    }

    #[test]
    fn choices_with_one_title_keep_their_own_values() {
        let qs = one(json!({ "type": "string", "oneOf": [
            { "const": "eu-1", "title": "Europe" }, { "const": "eu-2", "title": "Europe" }, { "const": "us", "title": "US" }
        ] }));
        assert_eq!(labels(&qs), ["\"eu-1\"", "\"eu-2\"", "US"]);
        assert_eq!(pick(&qs, "\"eu-2\""), Some(json!({ "q": "eu-2" })));
        // A value that reads as another's title: every one shows its value.
        let qs = one(json!({ "type": "string", "oneOf": [
            { "const": "a", "title": "A" }, { "const": "b", "title": "A" }, { "const": "c", "title": "\"a\"" }
        ] }));
        assert_eq!(labels(&qs), ["\"a\"", "\"b\"", "\"c\""]);
    }

    #[test]
    fn an_empty_choice_can_be_picked() {
        for field in [
            json!({ "type": "string", "oneOf": [{ "const": "", "title": "" }, { "const": "x", "title": "X" }] }),
            json!({ "type": "string", "enum": ["", "X"] }),
        ] {
            let qs = one(field);
            assert_eq!(labels(&qs), ["\"\"", "X"]);
            assert_eq!(pick(&qs, "\"\""), Some(json!({ "q": "" })));
        }
    }

    #[test]
    fn a_form_that_needs_two_choices_says_so_and_takes_no_fewer() {
        let targets = |min: u64, max: u64| {
            json!({ "type": "array", "title": "Targets", "minItems": min, "maxItems": max,
                "items": { "type": "string", "enum": ["Web", "Desktop, Linux", "Mobile"] } })
        };
        let qs = one(targets(2, 2));
        assert_eq!(qs[0].question.min_selections, Some(2));
        assert_eq!(pick(&qs, "Web"), None);
        assert_eq!(pick(&qs, "something else"), None);
        assert_eq!(pick(&qs, "Web, Desktop, Linux, Mobile"), None);
        assert_eq!(
            pick(&qs, "Web, Desktop, Linux"),
            Some(json!({ "q": ["Web", "Desktop, Linux"] }))
        );
        assert_eq!(one(targets(1, 3))[0].question.min_selections, None);
        // More than there are, or none at all: nothing worth asking.
        for (min, max) in [(4, 9), (2, 1), (0, 0)] {
            let params = json!({ "requestedSchema": { "properties": { "q": targets(min, max) } } });
            assert!(parse(&params, FormFlavor::Generic).is_none());
        }
    }
}
