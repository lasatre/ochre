//! How a policy's `settings` shape Ochre's settings (T3's `managedSettings.ts`). Policy values are
//! never written to the user's settings file by the overlay: defaults fill keys the file leaves
//! out, and locks are laid over the result on every read, so removing the policy brings the
//! user's own settings back. Paths are the dot paths of `settings.json`.

use std::collections::BTreeMap;

use ochre_core::PermissionMode;
use serde_json::{Map, Value};

use super::document::{ManagedSetting, RuntimeMode};
use crate::settings::Settings;

/// Per-project stores: admins lock the top-level key and the lock reaches every project.
const UNMANAGEABLE_KEYS: [&str; 1] = ["project_overrides"];

/// Top-level settings a project can override, with the key the override has. A lock on the
/// first applies inside each project (T3's `PROJECT_OVERRIDE_KEYS`).
const PROJECT_ALIASES: [(&str, &str); 12] = [
    ("default_provider", "default_model"),
    ("default_model", "default_model"),
    ("default_permission_mode", "default_permission_mode"),
    ("worktree_cleanup", "worktree_cleanup"),
    ("auto_settle_on_merge", "auto_settle_on_merge"),
    ("auto_settle_after_days", "auto_settle_after_days"),
    ("auto_settle_keep_prs", "auto_settle_keep_prs"),
    ("new_worktrees_start_from_origin", "start_from_origin"),
    ("branch_naming_mode", "branch_naming_mode"),
    ("branch_name_prefix", "branch_name_prefix"),
    ("branch_name_instructions", "branch_name_instructions"),
    ("thread_title_instructions", "thread_title_instructions"),
];

/// Settings another one overrides when it is set: `worktree_cleanup`, also per project, wins
/// over nothing else in Ochre, so the list is empty. Kept as a table for T3's rule.
const OVERRIDDEN_BY: [(&str, &str); 0] = [];

type Segments = Vec<String>;

fn segments(path: &str) -> Segments {
    path.split('.').map(str::to_owned).collect()
}

fn get_path<'a>(tree: &'a Value, segments: &[String]) -> Option<&'a Value> {
    let mut current = tree;
    for segment in segments {
        current = current.as_object()?.get(segment)?;
    }
    Some(current)
}

fn set_path(tree: Value, segments: &[String], value: Value) -> Value {
    let Some((head, rest)) = segments.split_first() else {
        return value;
    };
    let mut record = match tree {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let child = record.remove(head).unwrap_or(Value::Null);
    record.insert(head.clone(), set_path(child, rest, value));
    Value::Object(record)
}

/// A missing key and `null` are the same: `Option` settings that are unset do not serialize.
fn json_equal(left: Option<&Value>, right: Option<&Value>) -> bool {
    let norm = |v: Option<&Value>| match v {
        None | Some(Value::Null) => None,
        Some(other) => Some(other.clone()),
    };
    norm(left) == norm(right)
}

/// Fills keys `target` lacks from `defaults`, recursing into objects both sides hold.
fn fill_missing(target: Value, defaults: &Value) -> Value {
    let (Value::Object(mut target), Value::Object(defaults)) = (target.clone(), defaults) else {
        return target;
    };
    for (key, value) in defaults {
        let merged = match target.remove(key) {
            Some(existing) => fill_missing(existing, value),
            None => value.clone(),
        };
        target.insert(key.clone(), merged);
    }
    Value::Object(target)
}

/// Whether `value` agrees with a lock on every key it holds.
fn matches_lock(value: Option<&Value>, lock: Option<&Value>) -> bool {
    match (value, lock) {
        (Some(Value::Object(v)), Some(Value::Object(l))) => v
            .iter()
            .all(|(key, child)| child.is_null() || matches_lock(Some(child), l.get(key))),
        (v, l) => json_equal(v, l),
    }
}

/// Whether `value` holds a key `existing` does not, at any depth.
fn adds_keys(existing: &Value, value: &Value) -> bool {
    match (existing, value) {
        (Value::Object(e), Value::Object(v)) => v.iter().any(|(key, child)| match e.get(key) {
            Some(inner) => adds_keys(inner, child),
            None => true,
        }),
        _ => false,
    }
}

fn to_value(settings: &Settings) -> Value {
    serde_json::to_value(settings).unwrap_or(Value::Null)
}

fn built_in() -> Value {
    to_value(&Settings::default())
}

/// A policy value that looks like a credential: every user can read the policy.
fn holds_credential(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            let secret_flag = map.get("sensitive") == Some(&Value::Bool(true))
                && map
                    .get("value")
                    .and_then(Value::as_str)
                    .is_some_and(|v| !v.is_empty());
            secret_flag
                || map.iter().any(|(key, child)| {
                    let k = key.to_ascii_lowercase();
                    (k == "token" || k == "api_key" || k == "password" || k == "secret")
                        && child.as_str().is_some_and(|s| !s.is_empty())
                        || holds_credential(child)
                })
        }
        Value::Array(items) => items.iter().any(holds_credential),
        _ => false,
    }
}

/// Every path a policy can manage, with its built-in default, sorted.
pub fn list_manageable_settings() -> Vec<(String, Value)> {
    fn leaves(path: &str, value: &Value, out: &mut Vec<(String, Value)>) {
        match value {
            Value::Object(map) if !map.is_empty() => {
                for (key, child) in map {
                    leaves(&format!("{path}.{key}"), child, out);
                }
            }
            other => out.push((path.to_owned(), other.clone())),
        }
    }
    let mut out = Vec::new();
    if let Value::Object(map) = built_in() {
        for (key, value) in &map {
            if !UNMANAGEABLE_KEYS.contains(&key.as_str()) {
                leaves(key, value, &mut out);
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// T3's runtime mode of an Ochre permission mode; Plan is read-only, so it is the narrowest.
pub fn runtime_mode_of(mode: PermissionMode) -> RuntimeMode {
    match mode {
        PermissionMode::Supervised | PermissionMode::Plan => RuntimeMode::ApprovalRequired,
        PermissionMode::AcceptEdits => RuntimeMode::AutoAcceptEdits,
        PermissionMode::FullAccess => RuntimeMode::FullAccess,
    }
}

/// The broadest Ochre permission mode a ceiling allows.
pub fn broadest_permission_under(ceiling: RuntimeMode) -> PermissionMode {
    if ceiling >= RuntimeMode::FullAccess {
        PermissionMode::FullAccess
    } else if ceiling >= RuntimeMode::AutoAcceptEdits {
        PermissionMode::AcceptEdits
    } else {
        PermissionMode::Supervised
    }
}

#[derive(Clone, Debug)]
struct Entry {
    path: String,
    segments: Segments,
    value: Value,
}

/// The overlay for one policy's settings.
#[derive(Clone, Debug, Default)]
pub struct ManagedSettings {
    defaults_tree: Option<Value>,
    locks: Vec<Entry>,
    max_mode: Option<RuntimeMode>,
    pub locked_paths: Vec<String>,
}

impl ManagedSettings {
    pub fn unmanaged() -> Self {
        Self::default()
    }

    /// Builds the overlay, or describes the first entry this build cannot apply.
    pub fn make(
        settings: &BTreeMap<String, ManagedSetting>,
        max_mode: Option<RuntimeMode>,
    ) -> Result<Self, String> {
        let base = built_in();
        let mut defaults: Vec<Entry> = Vec::new();
        let mut locks: Vec<Entry> = Vec::new();
        for (path, setting) in settings {
            let segs = segments(path);
            if segs.iter().any(String::is_empty) {
                return Err(format!("\"{path}\" is not a settings path"));
            }
            let head = &segs[0];
            let known = base.as_object().is_some_and(|m| m.contains_key(head));
            if !known || UNMANAGEABLE_KEYS.contains(&head.as_str()) {
                return Err(format!(
                    "\"{path}\" is not a setting this version can manage"
                ));
            }
            let entry = Entry {
                path: path.clone(),
                segments: segs,
                value: setting.value.clone(),
            };
            if setting.locked {
                locks.push(entry);
            } else {
                defaults.push(entry);
            }
        }
        for lock in &locks {
            if let Some((_, by)) = OVERRIDDEN_BY.iter().find(|(overridden, by)| {
                (lock.path.starts_with(overridden)
                    || overridden.starts_with(&format!("{}.", lock.path)))
                    && !locks.iter().any(|other| other.path == *by)
            }) {
                return Err(format!(
                    "\"{}\" can be overridden by \"{by}\"; lock \"{by}\" too",
                    lock.path
                ));
            }
        }
        let all: Vec<&Entry> = defaults.iter().chain(locks.iter()).collect();
        // A user's stored null would leave a nested lock building a partial object, so lock the
        // whole setting instead.
        for entry in &all {
            for end in 1..entry.segments.len() {
                let nulled = set_path(base.clone(), &entry.segments[..end], Value::Null);
                if serde_json::from_value::<Settings>(nulled).is_ok() {
                    return Err(format!(
                        "\"{}\" is inside a setting that can be empty; manage \"{}\" as a whole",
                        entry.path,
                        entry.segments[..end].join(".")
                    ));
                }
            }
        }
        let applied = all.iter().fold(base.clone(), |tree, e| {
            set_path(tree, &e.segments, e.value.clone())
        });
        let decoded: Settings = serde_json::from_value(applied)
            .map_err(|_| "a managed setting has a value of the wrong type".to_owned())?;
        let round_trip = to_value(&decoded);
        if let Some(lost) = all
            .iter()
            .find(|e| !json_equal(get_path(&round_trip, &e.segments), Some(&e.value)))
        {
            return Err(format!(
                "\"{}\" is not a setting this version can manage, or its value is invalid",
                lost.path
            ));
        }
        if all.iter().any(|e| holds_credential(&e.value)) {
            return Err(
                "a managed setting holds a credential, which every user can read in the policy; deploy credentials another way"
                    .to_owned(),
            );
        }
        // Defaults fill in what the file leaves out, so an entry a default adds to a map would
        // come back each time the user removed it.
        if let Some(adds) = defaults
            .iter()
            .find(|e| match get_path(&base, &e.segments) {
                None | Some(Value::Null) => e.segments.len() > 1,
                Some(existing) => adds_keys(existing, &e.value),
            })
        {
            return Err(format!(
                "\"{}\" adds entries users could not remove; lock it instead",
                adds.path
            ));
        }
        // A managed default above the ceiling would start every thread in a mode the policy
        // refuses.
        if let Some(ceiling) = max_mode
            && all.iter().any(|e| e.path == "default_permission_mode")
            && runtime_mode_of(decoded.default_permission_mode).above(ceiling)
        {
            return Err(
                "\"default_permission_mode\" is above \"limits.maxRuntimeMode\"".to_owned(),
            );
        }
        let defaults_tree = (!defaults.is_empty()).then(|| {
            defaults.iter().fold(Value::Object(Map::new()), |tree, e| {
                set_path(tree, &e.segments, e.value.clone())
            })
        });
        let locked_paths = locks.iter().map(|e| e.path.clone()).collect();
        Ok(Self {
            defaults_tree,
            locks,
            max_mode,
            locked_paths,
        })
    }

    pub fn is_managed(&self) -> bool {
        self.defaults_tree.is_some() || !self.locks.is_empty() || self.max_mode.is_some()
    }

    /// Fills policy defaults into a parsed settings file before it is decoded.
    pub fn with_defaults(&self, persisted: Value) -> Value {
        match &self.defaults_tree {
            Some(defaults) => fill_missing(persisted, defaults),
            None => persisted,
        }
    }

    /// The effective settings: locked values laid over `current`, in each project's overrides
    /// too, and a default permission mode above the ceiling lowered to it.
    pub fn apply_locks(&self, current: &Settings) -> Settings {
        if self.locks.is_empty() && self.max_mode.is_none() {
            return current.clone();
        }
        let mut tree = to_value(current);
        for lock in &self.locks {
            tree = set_path(tree, &lock.segments, lock.value.clone());
            tree = strip_project_overrides(tree, &lock.segments[0]);
        }
        let mut settings: Settings =
            serde_json::from_value(tree).unwrap_or_else(|_| current.clone());
        if let Some(ceiling) = self.max_mode {
            let clamp = broadest_permission_under(ceiling);
            if runtime_mode_of(settings.default_permission_mode).above(ceiling) {
                settings.default_permission_mode = clamp;
            }
            for overrides in settings.project_overrides.values_mut() {
                if let Some(mode) = overrides.default_permission_mode
                    && runtime_mode_of(mode).above(ceiling)
                {
                    overrides.default_permission_mode = Some(clamp);
                }
            }
        }
        settings
    }

    /// Vets a write of `next` over the stored settings `current`: refused when it tries to move
    /// a locked path off its locked value; an allowed write keeps the user's stored values at
    /// locked paths, so a client re-sending the locked value does not overwrite what applies
    /// once the policy is gone. `Err` is the locked dot path.
    pub fn vet_write(&self, current: &Settings, next: &Settings) -> Result<Settings, String> {
        if self.locks.is_empty() {
            return Ok(next.clone());
        }
        let before = to_value(current);
        let after = to_value(next);
        for lock in &self.locks {
            let target = &lock.segments;
            let sent = get_path(&after, target);
            if !matches_lock(sent, Some(&lock.value)) {
                return Err(lock.path.clone());
            }
            if let Some(alias) = project_alias(&lock.segments[0]) {
                let empty = Map::new();
                let overrides = |tree: &Value| {
                    tree.get("project_overrides")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_else(|| empty.clone())
                };
                let (was, now) = (overrides(&before), overrides(&after));
                for (id, project) in &now {
                    let new = project.get(alias).filter(|v| !v.is_null());
                    let old = was.get(id).and_then(|p| p.get(alias));
                    if new.is_some()
                        && !json_equal(new, old)
                        && !matches_lock(new, Some(&lock.value))
                    {
                        return Err(lock.path.clone());
                    }
                }
            }
        }
        let mut kept = after;
        for lock in &self.locks {
            kept = match get_path(&before, &lock.segments) {
                Some(stored) => set_path(kept, &lock.segments, stored.clone()),
                None => remove_path(kept, &lock.segments),
            };
            if let Some(alias) = project_alias(&lock.segments[0]) {
                kept = restore_project_alias(kept, &before, alias);
            }
        }
        serde_json::from_value(kept).map_err(|_| lock_path_of(&self.locks))
    }
}

fn lock_path_of(locks: &[Entry]) -> String {
    locks.first().map(|l| l.path.clone()).unwrap_or_default()
}

fn project_alias(head: &str) -> Option<&'static str> {
    PROJECT_ALIASES
        .iter()
        .find(|(top, _)| *top == head)
        .map(|(_, alias)| *alias)
}

fn remove_path(tree: Value, segments: &[String]) -> Value {
    let Some((head, rest)) = segments.split_first() else {
        return tree;
    };
    let Value::Object(mut map) = tree else {
        return tree;
    };
    if rest.is_empty() {
        map.remove(head);
    } else if let Some(child) = map.remove(head) {
        map.insert(head.clone(), remove_path(child, rest));
    }
    Value::Object(map)
}

/// A locked key makes every project's override of it moot; the effective view drops it.
fn strip_project_overrides(tree: Value, head: &str) -> Value {
    let Some(alias) = project_alias(head) else {
        return tree;
    };
    let Value::Object(mut map) = tree else {
        return tree;
    };
    if let Some(Value::Object(projects)) = map.get_mut("project_overrides") {
        for project in projects.values_mut() {
            if let Value::Object(fields) = project {
                fields.remove(alias);
            }
        }
    }
    Value::Object(map)
}

/// Puts back each project's stored override of `alias`, which the effective view hid.
fn restore_project_alias(tree: Value, before: &Value, alias: &str) -> Value {
    let Value::Object(mut map) = tree else {
        return tree;
    };
    let stored = before.get("project_overrides").and_then(Value::as_object);
    if let Some(Value::Object(projects)) = map.get_mut("project_overrides") {
        for (id, project) in projects.iter_mut() {
            let Value::Object(fields) = project else {
                continue;
            };
            match stored.and_then(|s| s.get(id)).and_then(|p| p.get(alias)) {
                Some(old) => {
                    fields.insert(alias.to_owned(), old.clone());
                }
                None => {
                    fields.remove(alias);
                }
            }
        }
    }
    Value::Object(map)
}
