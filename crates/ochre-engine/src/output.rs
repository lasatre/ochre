//! T3's results as data (`orchestration-v2/runOutput.ts`): a message can ask its turn to return a
//! value matching a JSON Schema; the agent hands it back with `submit_output` and a value that
//! does not fit is rejected with what did not.

use serde_json::Value;

/// The schema travels with the turn and into the prompt, so T3 caps it.
pub const MAX_SCHEMA_CHARS: usize = 32_000;
/// T3's limit on a submitted value's JSON text.
pub const MAX_OUTPUT_CHARS: usize = 200_000;

fn compile(schema: &Value) -> Result<jsonschema::Validator, ()> {
    jsonschema::validator_for(schema).map_err(|_| ())
}

/// Why a declared output schema cannot be used, or `None` when it can.
pub fn schema_problem(schema: &Value) -> Option<String> {
    if schema.to_string().chars().count() > MAX_SCHEMA_CHARS {
        return Some(format!(
            "The output schema is larger than {MAX_SCHEMA_CHARS} characters."
        ));
    }
    compile(schema)
        .is_err()
        .then(|| "The output schema is not a usable JSON Schema.".to_owned())
}

/// Whether a message is a command its provider runs itself, which takes no appended
/// instructions (T3's `isProviderCommand`; `/goal` is the goal command).
fn is_provider_command(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    text == "/compact" || text == "/logout" || text == "/goal" || text.starts_with("/goal ")
}

/// Why a message cannot be asked for a result under `schema`, or `None` when it can.
pub fn request_problem(schema: &Value, message: &str) -> Option<String> {
    if is_provider_command(message) {
        return Some("A command cannot be asked for a result. Ask for it in a message.".into());
    }
    schema_problem(schema)
}

/// Appended to the turn's prompt: the agent learns the shape and how to hand the result back.
pub fn instructions(schema: &Value) -> String {
    [
        "A program reads the result of this turn, not a person.",
        "When the work is done, call the `submit_output` tool once with `json` set to JSON text matching this JSON Schema:",
        &schema.to_string(),
        "If you could not finish, still submit, with the fields that say so. A rejected submission names what did not fit: correct it and submit again.",
    ]
    .join("\n")
}

/// Checks what an agent submitted against the schema its turn declared; the value is kept as
/// submitted. The error is the rejection as told to the agent.
pub fn check(schema: &Value, json: &str) -> Result<Value, String> {
    let value: Value =
        serde_json::from_str(json).map_err(|_| "`json` is not valid JSON text.".to_owned())?;
    let validator = compile(schema)
        .map_err(|()| "The output schema is not a usable JSON Schema.".to_owned())?;
    let errors: Vec<String> = validator
        .iter_errors(&value)
        .map(|e| format!("{e} (at {})", e.instance_path))
        .collect();
    if errors.is_empty() {
        return Ok(value);
    }
    let detail: String = errors.join("\n").chars().take(2000).collect();
    Err(format!("The result does not match the schema.\n{detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": { "ok": { "type": "boolean" }, "count": { "type": "integer" } },
            "required": ["ok"],
            "additionalProperties": false
        })
    }

    #[test]
    fn a_value_is_kept_as_submitted_or_rejected_with_why() {
        assert_eq!(
            check(&schema(), r#"{"ok":true,"count":2}"#),
            Ok(json!({"ok": true, "count": 2}))
        );
        assert_eq!(
            check(&schema(), "{").expect_err("not json"),
            "`json` is not valid JSON text."
        );
        let rejected = check(&schema(), r#"{"count":"x","extra":1}"#).expect_err("rejected");
        assert!(
            rejected.starts_with("The result does not match the schema.\n"),
            "{rejected}"
        );
        assert!(
            rejected.contains("ok") && rejected.contains("count"),
            "{rejected}"
        );
        // An open schema keeps keys it does not name.
        assert!(check(&json!({"type": "object"}), r#"{"x":1}"#).is_ok());
    }

    #[test]
    fn schemas_and_messages_are_checked_before_a_turn_asks() {
        assert_eq!(schema_problem(&schema()), None);
        assert_eq!(
            schema_problem(&json!({"type": 5})).as_deref(),
            Some("The output schema is not a usable JSON Schema.")
        );
        let big = json!({"description": "x".repeat(MAX_SCHEMA_CHARS)});
        assert!(
            schema_problem(&big)
                .expect("too big")
                .contains("larger than 32000")
        );
        assert_eq!(
            request_problem(&schema(), "/compact").as_deref(),
            Some("A command cannot be asked for a result. Ask for it in a message.")
        );
        assert_eq!(request_problem(&schema(), "summarize"), None);
        assert!(instructions(&schema()).contains("`submit_output`"));
    }
}
