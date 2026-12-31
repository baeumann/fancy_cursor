//! Light client-side manifest checks.  The base validates and sanitises fully (and silently drops invalid
//! controls); this reports mistakes early, with the same limits as `addons/manifest.schema.json`.

use serde_json::Value;

const SETTING_TYPES: &[&str] = &[
    "text", "password", "number", "checkbox", "select", "json", "list",
];
const COLUMN_TYPES: &[&str] = &["text", "number", "checkbox", "select", "time", "date"];

/// `^[a-z][a-z0-9_]{0,47}$`
pub fn is_valid_setting_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some('a'..='z'))
        && key.len() <= 48
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

/// `^[a-z0-9][a-z0-9-]{0,47}$`
pub fn is_valid_action_id(id: &str) -> bool {
    id.len() <= 48
        && id
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `^[a-z0-9][a-z0-9-]{0,63}$`
pub fn is_valid_addon_id(id: &str) -> bool {
    id.len() <= 64
        && id
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// All problems found in `manifest` (empty = fine).
pub fn manifest_problems(manifest: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(map) = manifest.as_object() else {
        return vec!["The manifest must be a JSON object.".into()];
    };
    match map.get("name").and_then(Value::as_str) {
        Some(name) if !name.trim().is_empty() && name.chars().count() <= 100 => {}
        _ => problems.push("name is required (1-100 characters).".into()),
    }
    let mut keys = std::collections::HashSet::new();
    match map.get("settings") {
        None => {}
        Some(Value::Array(settings)) => {
            if settings.len() > 64 {
                problems.push("settings: at most 64 controls.".into());
            }
            for setting in settings {
                check_setting(setting, &mut keys, &mut problems);
            }
        }
        Some(_) => problems.push("settings must be a list.".into()),
    }
    match map.get("actions") {
        None => {}
        Some(Value::Array(actions)) => {
            if actions.len() > 32 {
                problems.push("actions: at most 32 actions.".into());
            }
            let mut ids = std::collections::HashSet::new();
            for action in actions {
                let id = action.get("id").and_then(Value::as_str).unwrap_or("");
                if !is_valid_action_id(id) {
                    problems.push(format!(
                        "action id '{id}' must match [a-z0-9][a-z0-9-]{{0,47}}."
                    ));
                } else if !ids.insert(id.to_owned()) {
                    problems.push(format!("action id '{id}' is used twice."));
                }
                if let Some(args) = action.get("args") {
                    let ok = args.as_array().is_some_and(|list| {
                        list.len() <= 16
                            && list
                                .iter()
                                .all(|a| a.as_str().is_some_and(|s| s.len() <= 256))
                    });
                    if !ok {
                        problems.push(format!("action '{id}': args must be up to 16 strings of at most 256 characters."));
                    }
                }
            }
        }
        Some(_) => problems.push("actions must be a list.".into()),
    }
    problems
}

fn check_setting(
    setting: &Value,
    keys: &mut std::collections::HashSet<String>,
    problems: &mut Vec<String>,
) {
    let key = setting.get("key").and_then(Value::as_str).unwrap_or("");
    if !is_valid_setting_key(key) {
        problems.push(format!(
            "setting key '{key}' must match [a-z][a-z0-9_]{{0,47}}."
        ));
        return;
    }
    if !keys.insert(key.to_owned()) {
        problems.push(format!("setting key '{key}' is used twice."));
    }
    let kind = setting
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("text");
    if !SETTING_TYPES.contains(&kind) {
        problems.push(format!("setting '{key}': unknown type '{kind}'."));
    }
    let options = |value: &Value| {
        value
            .get("options")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0)
    };
    if kind == "select" && !(1..=50).contains(&options(setting)) {
        problems.push(format!("setting '{key}': select needs 1-50 options."));
    }
    if kind == "number" {
        let (min, max) = (
            setting.get("min").and_then(Value::as_f64),
            setting.get("max").and_then(Value::as_f64),
        );
        if matches!((min, max), (Some(min), Some(max)) if min > max) {
            problems.push(format!("setting '{key}': min is greater than max."));
        }
    }
    if kind == "list" {
        match setting.get("columns").and_then(Value::as_array) {
            Some(columns) if (1..=12).contains(&columns.len()) => {
                for column in columns {
                    let ckey = column.get("key").and_then(Value::as_str).unwrap_or("");
                    let ckind = column.get("type").and_then(Value::as_str).unwrap_or("text");
                    if !is_valid_setting_key(ckey) || !COLUMN_TYPES.contains(&ckind) {
                        problems.push(format!(
                            "setting '{key}': invalid column '{ckey}' ({ckind})."
                        ));
                    } else if ckind == "select" && !(1..=50).contains(&options(column)) {
                        problems.push(format!(
                            "setting '{key}': select column '{ckey}' needs options."
                        ));
                    }
                }
            }
            _ => problems.push(format!("setting '{key}': a list needs 1-12 columns.")),
        }
    }
}

/// `Err(text)` with every problem joined, for `?` in add-on start-up code.
pub fn validate_manifest(manifest: &Value) -> Result<(), String> {
    let problems = manifest_problems(manifest);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn good_manifest_passes() {
        let manifest = json!({"name": "x", "settings": [
            {"key": "host", "type": "text"},
            {"key": "mode", "type": "select", "options": [{"value": "a"}]},
            {"key": "rows", "type": "list", "columns": [{"key": "t", "type": "time"}]}
        ], "actions": [{"id": "ping", "args": ["--ping"]}]});
        assert_eq!(manifest_problems(&manifest), Vec::<String>::new());
    }

    #[test]
    fn obvious_mistakes_are_reported() {
        for bad in [
            json!({}),
            json!("nope"),
            json!({"name": "x", "settings": [{"key": "Bad Key", "type": "text"}]}),
            json!({"name": "x", "settings": [{"key": "k", "type": "select"}]}),
            json!({"name": "x", "settings": [{"key": "k", "type": "list"}]}),
            json!({"name": "x", "actions": [{"id": "Not Valid"}]}),
            json!({"name": "x", "settings": [{"key": "k", "type": "number", "min": 5, "max": 1}]}),
        ] {
            assert!(!manifest_problems(&bad).is_empty(), "{bad}");
        }
    }

    #[test]
    fn id_patterns() {
        assert!(is_valid_addon_id("my-addon-2"));
        assert!(!is_valid_addon_id("Bad ID"));
        assert!(!is_valid_addon_id("-x"));
        assert!(!is_valid_addon_id(&"a".repeat(65)));
    }
}
