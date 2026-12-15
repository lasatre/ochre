//! The Group Policy template (T3's `policyTemplates.ts`, Windows part): `ochre.admx` and its
//! en-US `ochre.adml`. There is no macOS profile; Ochre is a Windows app today.

use super::source::{REGISTRY_GROUPS_PUBLIC, REGISTRY_KEY};
use ochre_wire::policy::KNOWN_DRIVERS;

struct Policy {
    id: &'static str,
    title: &'static str,
    help: String,
    /// A policy whose Enabled and Disabled states are themselves the value.
    toggle: Option<&'static str>,
    elements: Option<Vec<Element>>,
}

enum Element {
    Text {
        name: &'static str,
        label: &'static str,
        json: bool,
    },
    Enum {
        name: &'static str,
        label: &'static str,
        items: Vec<(&'static str, &'static str)>,
        default_item: usize,
    },
    Checkbox {
        list: Option<&'static str>,
        name: String,
        label: String,
        default_checked: bool,
    },
}

const NOT_USED: &str = "\n\nOchre has no remote clients and no T3 servers: this setting is accepted so a T3 policy validates, and has no effect.";

fn policies() -> Vec<Policy> {
    let modes = vec![
        ("approval-required", "Supervised"),
        ("auto-accept-edits", "Auto-accept edits"),
        ("auto", "Auto"),
        ("full-access", "Full access"),
    ];
    let toggle = |id: &'static str, title: &'static str, help: &str, used: bool| Policy {
        id,
        title,
        help: if used {
            help.to_owned()
        } else {
            format!("{help}{NOT_USED}")
        },
        toggle: Some(id),
        elements: None,
    };
    vec![
        Policy {
            id: "Organization",
            title: "Organization",
            help: "Required whenever any other Ochre policy is set: Ochre will not start with policies that do not name an organization.\n\nUsers see the name as \"Managed by <organization>\" beside every control the policy locks. The support URL is optional.".to_owned(),
            toggle: None,
            elements: Some(vec![
                Element::Text { name: "Organization", label: "Organization name", json: false },
                Element::Text { name: "SupportUrl", label: "Support URL (optional)", json: false },
            ]),
        },
        Policy {
            id: "MaxRuntimeMode",
            title: "Broadest permission mode",
            help: "The broadest permission mode any thread may use, including threads agents and scheduled tasks start. Ochre's modes are Supervised, Auto-accept edits and Full access; Auto allows up to Auto-accept edits.\n\nA thread already above it cannot run another turn until someone lowers its mode. Under this limit, each provider's launch settings (binary path, launch arguments, environment variables) come only from the policy.\n\nDisabled or Not Configured: no restriction.".to_owned(),
            toggle: None,
            elements: Some(vec![Element::Enum {
                name: "MaxRuntimeMode",
                label: "Broadest permission mode",
                items: modes,
                default_item: 1,
            }]),
        },
        Policy {
            id: "Clients",
            title: "Allowed clients",
            help: format!("What may connect to Ochre on this machine.{NOT_USED}"),
            toggle: None,
            elements: Some(vec![
                Element::Checkbox { list: Some("Clients"), name: "desktop".into(), label: "Desktop app on this machine".into(), default_checked: true },
                Element::Checkbox { list: Some("Clients"), name: "local-browser".into(), label: "A browser on this machine".into(), default_checked: true },
                Element::Checkbox { list: Some("Clients"), name: "remote".into(), label: "Remote: phones and other computers".into(), default_checked: false },
            ]),
        },
        toggle("Connect", "Allow T3 Connect", "Disabled turns T3 Connect off and unlinks this machine.", false),
        toggle("WebhookTasks", "Allow webhook tasks", "Disabled stops scheduled tasks from using webhook triggers. Existing webhook tasks are kept but do not run.", true),
        toggle("BrowserCookieImport", "Allow importing browser cookies", "Disabled stops users from importing cookies from another browser into Ochre's browser. Ochre has no cookie import yet, so it is accepted and has no effect.", true),
        toggle("PreviewTunnel", "Allow the preview tunnel", "Disabled stops other devices from opening this machine's local servers through Ochre.", false),
        toggle("WorktreeLayoutCommands", "Allow project worktree layout commands", "Disabled stops Ochre from running the worktreeLayout commands a project's file declares, even ones a person approved. A worktree thread then cannot be created in a project that declares them.", true),
        toggle("Telemetry", "Allow usage data", "Disabled stops product usage data. Ochre sends none, so it is accepted and has no effect.", true),
        Policy {
            id: "AllowedDrivers",
            title: "Allowed providers",
            help: "Only the checked providers may run. Threads on other providers stay, marked unavailable.\n\nDisabled or Not Configured: no restriction.".to_owned(),
            toggle: None,
            elements: Some(
                KNOWN_DRIVERS
                    .iter()
                    .map(|(driver, label)| Element::Checkbox {
                        list: Some("AllowedDrivers"),
                        name: (*driver).to_owned(),
                        label: (*label).to_owned(),
                        default_checked: *driver == "claudeAgent",
                    })
                    .collect(),
            ),
        },
        Policy {
            id: "Updates",
            title: "Updates",
            help: format!("Off stops Ochre from checking for updates, for machines that receive Ochre through device management.{NOT_USED}"),
            toggle: None,
            elements: Some(vec![
                Element::Enum { name: "UpdatesMode", label: "Updates", items: vec![("auto", "Automatic"), ("off", "Off")], default_item: 0 },
                Element::Text { name: "UpdatesFeedUrl", label: "Feed URL (optional)", json: false },
                Element::Checkbox { list: None, name: "AllowNightly".into(), label: "Allow the nightly channel".into(), default_checked: true },
            ]),
        },
        Policy {
            id: "Settings",
            title: "Managed settings (JSON)",
            help: "Defaults and locks for Ochre's settings, as the \"settings\" object of an Ochre policy. Each key is a settings.json path; each value is {\"value\": ..., \"locked\": true|false}.\n\nExample: {\"auto_titles\": {\"value\": false, \"locked\": true}}\n\nRun \"ochre policy check\" on a policy file with the same object to validate it first, and \"ochre policy settings\" to list the paths.".to_owned(),
            toggle: None,
            elements: Some(vec![Element::Text { name: "Settings", label: "Settings JSON", json: true }]),
        },
        Policy {
            id: "ProviderInstances",
            title: "Provider settings (JSON)",
            help: "Fields set on every instance of a provider, as the \"limits.providers.instances\" object of an Ochre policy: environment variables, binaryPath, launchArgs.\n\nExample: {\"claudeAgent\": {\"locked\": true, \"environment\": [{\"name\": \"CLAUDE_CODE_USE_BEDROCK\", \"value\": \"1\"}]}}\n\nEvery user on the machine can read this value, so do not put credentials in it.".to_owned(),
            toggle: None,
            elements: Some(vec![Element::Text { name: "ProviderInstances", label: "Provider settings JSON", json: true }]),
        },
    ]
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        // XML parsers can normalize literal carriage returns before decoding text.
        .replace('\r', "&#13;")
}

/// ADMX keys are relative to the hive the policy class picks.
fn admx_key() -> &'static str {
    REGISTRY_KEY.trim_start_matches("HKLM\\")
}

fn element_id(element: &Element) -> String {
    match element {
        Element::Text { name, .. } | Element::Enum { name, .. } => (*name).to_owned(),
        Element::Checkbox {
            list: Some(list),
            name,
            ..
        } => format!("{list}_{name}"),
        Element::Checkbox { name, .. } => name.clone(),
    }
}

fn admx_element(element: &Element) -> String {
    let id = element_id(element);
    match element {
        Element::Text { name, json, .. } => format!(
            "<text id=\"{id}\" valueName=\"{name}\"{}{} />",
            if *name == "Organization" {
                " required=\"true\""
            } else {
                ""
            },
            if *json { " maxLength=\"32767\"" } else { "" }
        ),
        Element::Enum { name, items, .. } => {
            let mut lines = vec![format!(
                "<enum id=\"{id}\" valueName=\"{name}\" required=\"true\">"
            )];
            for (value, _) in items {
                lines.push(format!(
                    "  <item displayName=\"$(string.{id}_{value})\"><value><string>{value}</string></value></item>"
                ));
            }
            lines.push("</enum>".to_owned());
            lines.join("\n          ")
        }
        Element::Checkbox { list, name, .. } => format!(
            "<boolean id=\"{id}\"{} valueName=\"{}\"><trueValue><decimal value=\"1\" /></trueValue><falseValue><decimal value=\"0\" /></falseValue></boolean>",
            list.map_or_else(String::new, |l| format!(" key=\"{}\\{l}\"", admx_key())),
            escape_xml(name)
        ),
    }
}

/// The language-neutral Group Policy template.
pub fn windows_admx() -> String {
    let key = admx_key();
    let body: Vec<String> = policies()
        .iter()
        .map(|policy| {
            let head = format!(
                "<policy name=\"{id}\" class=\"Machine\" displayName=\"$(string.{id})\" explainText=\"$(string.{id}_Help)\" key=\"{key}\"",
                id = policy.id
            );
            let common = "<parentCategory ref=\"Ochre\" />\n      <supportedOn ref=\"SUPPORTED_Ochre\" />";
            if let Some(toggle) = policy.toggle {
                return format!(
                    "    {head} valueName=\"{toggle}\">\n      {common}\n      <enabledValue><decimal value=\"1\" /></enabledValue>\n      <disabledValue><decimal value=\"0\" /></disabledValue>\n    </policy>"
                );
            }
            let grouped = REGISTRY_GROUPS_PUBLIC.contains(&policy.id);
            let elements: Vec<String> = policy
                .elements
                .iter()
                .flatten()
                .map(admx_element)
                .collect();
            format!(
                "    {head}{value_name} presentation=\"$(presentation.{id})\">\n      {common}{enabled}\n      <elements>\n        {elements}\n      </elements>\n    </policy>",
                value_name = if grouped {
                    format!(" valueName=\"{}\"", policy.id)
                } else {
                    String::new()
                },
                id = policy.id,
                enabled = if grouped {
                    "\n      <enabledValue><decimal value=\"1\" /></enabledValue>\n      <disabledValue><decimal value=\"0\" /></disabledValue>"
                } else {
                    ""
                },
                elements = elements.join("\n        ")
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<policyDefinitions xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" revision=\"1.0\" schemaVersion=\"1.0\" xmlns=\"http://schemas.microsoft.com/GroupPolicy/2006/07/PolicyDefinitions\">\n  <policyNamespaces>\n    <target prefix=\"ochre\" namespace=\"Ochre.Policies.Ochre\" />\n  </policyNamespaces>\n  <resources minRequiredRevision=\"1.0\" />\n  <supportedOn>\n    <definitions>\n      <definition name=\"SUPPORTED_Ochre\" displayName=\"$(string.SUPPORTED_Ochre)\" />\n    </definitions>\n  </supportedOn>\n  <categories>\n    <category name=\"Ochre\" displayName=\"$(string.Ochre)\" />\n  </categories>\n  <policies>\n{}\n  </policies>\n</policyDefinitions>\n",
        body.join("\n")
    )
}

fn presentation_element(element: &Element) -> String {
    let id = element_id(element);
    match element {
        Element::Text { label, .. } => format!(
            "<textBox refId=\"{id}\"><label>{}</label></textBox>",
            escape_xml(label)
        ),
        Element::Enum {
            label,
            default_item,
            ..
        } => format!(
            "<dropdownList refId=\"{id}\" noSort=\"true\" defaultItem=\"{default_item}\">{}</dropdownList>",
            escape_xml(label)
        ),
        Element::Checkbox {
            label,
            default_checked,
            ..
        } => format!(
            "<checkBox refId=\"{id}\" defaultChecked=\"{default_checked}\">{}</checkBox>",
            escape_xml(label)
        ),
    }
}

/// The en-US strings and dialog layouts for [`windows_admx`].
pub fn windows_adml() -> String {
    let mut strings: Vec<(String, String)> = vec![
        ("Ochre".into(), "Ochre".into()),
        (
            "SUPPORTED_Ochre".into(),
            "Ochre with managed policy support".into(),
        ),
    ];
    let mut presentations: Vec<String> = Vec::new();
    for policy in policies() {
        strings.push((policy.id.to_owned(), policy.title.to_owned()));
        strings.push((format!("{}_Help", policy.id), policy.help.clone()));
        for element in policy.elements.iter().flatten() {
            if let Element::Enum { items, .. } = element {
                for (value, label) in items {
                    strings.push((
                        format!("{}_{value}", element_id(element)),
                        (*label).to_owned(),
                    ));
                }
            }
        }
        if let Some(elements) = &policy.elements {
            presentations.push(format!(
                "      <presentation id=\"{}\">\n        {}\n      </presentation>",
                policy.id,
                elements
                    .iter()
                    .map(presentation_element)
                    .collect::<Vec<_>>()
                    .join("\n        ")
            ));
        }
    }
    let strings: Vec<String> = strings
        .iter()
        .map(|(id, text)| format!("      <string id=\"{id}\">{}</string>", escape_xml(text)))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<policyDefinitionResources xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" revision=\"1.0\" schemaVersion=\"1.0\" xmlns=\"http://schemas.microsoft.com/GroupPolicy/2006/07/PolicyDefinitions\">\n  <displayName>Ochre</displayName>\n  <description>Policies for Ochre</description>\n  <resources>\n    <stringTable>\n{}\n    </stringTable>\n    <presentationTable>\n{}\n    </presentationTable>\n  </resources>\n</policyDefinitionResources>\n",
        strings.join("\n"),
        presentations.join("\n")
    )
}
