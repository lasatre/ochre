//! A theme as an HTML page gets it.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A theme as the page gets it: its appearance and the variables, in the order they are set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Theme {
    pub dark: bool,
    pub variables: Vec<(String, String)>,
}

impl Theme {
    pub fn appearance(&self) -> &'static str {
        if self.dark { "dark" } else { "light" }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.variables
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// `{appearance, variables}` as the page's bootstrap reads it from the address fragment.
    pub fn to_json(&self) -> Value {
        let variables: serde_json::Map<String, Value> = self
            .variables
            .iter()
            .map(|(n, v)| (n.clone(), json!(v)))
            .collect();
        json!({ "appearance": self.appearance(), "variables": variables })
    }

    /// The address fragment that carries the theme into the page.
    pub fn fragment(&self) -> String {
        let text = self.to_json().to_string();
        let mut out = format!("#{THEME_FRAGMENT_KEY}=");
        for byte in text.bytes() {
            // `encodeURIComponent`'s unreserved set.
            if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
                out.push(char::from(byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }
}

pub const THEME_FRAGMENT_KEY: &str = "ochre-theme";
