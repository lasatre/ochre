//! How a computer that runs Ochre introduces itself to the windows that connect to it.

use serde::{Deserialize, Serialize};

/// The longest name, in characters (T3's `ENVIRONMENT_NAME_MAX_LENGTH`).
pub const NAME_MAX: usize = 64;

/// What sort of computer it is, for its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MachineKind {
    Desktop,
    Laptop,
    Server,
    Cloud,
    /// One only a newer Ochre knows.
    #[serde(other)]
    Unknown,
}

/// What a host says about its computer in its [`crate::ServerMessage::Hello`]. Its version is
/// the hello's [`crate::VERSION_FEATURE`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct About {
    pub label: String,
    /// `windows`, `linux`, `macos`, as Rust names them.
    pub os: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<MachineKind>,
}

/// `text` as a name to show: one line, without the characters that hide or turn text around,
/// and at most [`NAME_MAX`] long. `None` when nothing is left of it.
pub fn shown_name(text: &str) -> Option<String> {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let clean: String = text.chars().filter(|c| !hidden(*c)).collect();
    let short: String = clean.trim().chars().take(NAME_MAX).collect();
    let short = short.trim_end();
    (!short.is_empty()).then(|| short.to_owned())
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::ServerMessage;

    #[test]
    fn a_name_is_one_short_line_of_visible_text() {
        assert_eq!(shown_name("  Work box "), Some("Work box".into()));
        assert_eq!(shown_name("a\nb\u{202e}c\u{200b}"), Some("abc".into()));
        assert_eq!(shown_name(" \t\n"), None);
        assert_eq!(shown_name(&"é".repeat(100)).unwrap().chars().count(), 64);
    }

    #[test]
    fn hosts_and_windows_of_other_versions_still_greet_each_other() {
        // An older host says nothing about itself.
        let old = r#"{"type":"hello","protocol":1,"host_id":"h","home_id":"o","features":[]}"#;
        let ServerMessage::Hello { about, .. } = serde_json::from_str(old).unwrap() else {
            panic!("a hello");
        };
        assert_eq!(about, None);
        // A newer one says more, and knows more kinds.
        let new = r#"{"type":"hello","protocol":1,"host_id":"h","home_id":"o","features":[],
            "about":{"label":"Box","os":"linux","kind":"wristwatch","color":"red"},"more":1}"#;
        let ServerMessage::Hello { about, .. } = serde_json::from_str(new).unwrap() else {
            panic!("a hello");
        };
        let about = about.unwrap();
        assert_eq!((about.label.as_str(), about.os.as_str()), ("Box", "linux"));
        assert_eq!(about.kind, Some(MachineKind::Unknown));

        // An older window reads the hello of this version.
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "kebab-case")]
        enum OldMessage {
            Hello { home_id: String },
        }
        let ours = ServerMessage::Hello {
            protocol: crate::PROTOCOL,
            host_id: "h".into(),
            home_id: "o".into(),
            features: vec![],
            about: Some(about),
        };
        let OldMessage::Hello { home_id } =
            serde_json::from_str(&serde_json::to_string(&ours).unwrap()).unwrap();
        assert_eq!(home_id, "o");
    }
}
