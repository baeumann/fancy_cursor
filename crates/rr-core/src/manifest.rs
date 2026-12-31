//! Add-on manifests: validation and normalisation of the UI schema an add-on registers (settings and
//! actions), config validation/merge with defaults, secret redaction, id rules.
//!
//! Only the pure parts of the Python `addons.py` / `addon_api.py` live here.  Discovery, processes,
//! approval and HTTP routing belong to the base app, which uses these types:
//!
//! * [`Manifest::parse`] sanitises whatever an add-on sent (bad settings/actions are *dropped*, structural
//!   errors are refused) and [`Manifest::to_json`] gives the normalised form shown in the panel;
//! * [`apply_settings`] is `save_config` without I/O, [`validate_config`] its simple form;
//! * [`redact`] hides secrets for panel responses; [`merge_with_defaults`] builds the config an add-on gets.
//!
//! JSON key order of settings is canonical (`key, label, type, default, min, max, step, max_length, secret,
//! wide, options, placeholder, description, columns, max_rows`); properties that make no sense for the
//! setting's type (e.g. `options` on a text setting) are dropped.

use crate::pyval;
use crate::{Error, Result};
use serde::{Serialize, Serializer};
use serde_json::{json, Map, Value};

/// Version of the add-on HTTP protocol, reported by `/v1/health` and on connect.
pub const API_VERSION: u32 = 1;
/// Panel/SDK header carrying the session token.
pub const TOKEN_HEADER: &str = "X-Rubber-Ring-Addon-Token";
/// A folder add-on that sends no heartbeat for this long disappears.
pub const HEARTBEAT_TIMEOUT_SECONDS: f64 = 12.0;
/// An HTTP-connected add-on must poll (or heartbeat) at least this often.
pub const CONNECTION_TIMEOUT_SECONDS: f64 = 20.0;
/// Longest long-poll wait.
pub const POLL_WAIT_SECONDS: f64 = 10.0;
/// Log viewer reads at most this many bytes.
pub const MAX_LOG_BYTES: u64 = 64 * 1024;
/// An action must be answered within this time.
pub const ACTION_TIMEOUT_SECONDS: f64 = 30.0;
/// Messages queued for one add-on session.
pub const MAX_QUEUED_MESSAGES: usize = 64;
/// Maximum rows of a `list` setting.
pub const MAX_LIST_ROWS: usize = 200;
/// Maximum JSON size of a `list` value.
pub const MAX_LIST_BYTES: usize = 64 * 1024;
/// Maximum JSON size of a `json` value.
pub const MAX_JSON_BYTES: usize = 16 * 1024;
/// Maximum number of settings per add-on.
pub const MAX_SETTINGS: usize = 64;
/// Maximum number of actions per add-on.
pub const MAX_ACTIONS: usize = 32;
/// Maximum number of columns of a `list` setting.
pub const MAX_COLUMNS: usize = 12;

fn id_like(
    s: &str,
    max_len: usize,
    first: impl Fn(char) -> bool,
    rest: impl Fn(char) -> bool,
) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if first(c) => {}
        _ => return false,
    }
    s.chars().count() <= max_len && chars.all(rest)
}

/// Add-on id: 1-64 characters `a-z 0-9 -`, starting with a letter or digit.
pub fn is_valid_addon_id(s: &str) -> bool {
    id_like(
        s,
        64,
        |c| c.is_ascii_lowercase() || c.is_ascii_digit(),
        |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-',
    )
}

/// Setting/column key: `[a-z][a-z0-9_]{0,47}`.
pub fn is_valid_setting_key(s: &str) -> bool {
    id_like(
        s,
        48,
        |c| c.is_ascii_lowercase(),
        |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_',
    )
}

/// Action id: `[a-z0-9][a-z0-9-]{0,47}`.
pub fn is_valid_action_id(s: &str) -> bool {
    id_like(
        s,
        48,
        |c| c.is_ascii_lowercase() || c.is_ascii_digit(),
        |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-',
    )
}

/// The message the API returns for a bad add-on id.
pub const BAD_ID_MESSAGE: &str =
    "The add-on id must be 1-64 characters: lowercase letters, digits and '-', starting with a letter or digit.";

/// Turns a file/folder name into an add-on id (`RubberRingScheduler` -> `rubber-ring-scheduler`).
pub fn slug(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut split = String::new();
    for (i, c) in chars.iter().enumerate() {
        if i > 0
            && c.is_ascii_uppercase()
            && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit())
        {
            split.push('-');
        }
        split.push(*c);
    }
    let mut out = String::new();
    let mut pending_dash = false;
    for c in split.chars() {
        if c.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(c.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    let out = pyval::truncate_chars(&out, 64);
    if out.is_empty() {
        "addon".into()
    } else {
        out
    }
}

/// Display name for an add-on that has not registered yet (`rubber-ring-scheduler` -> `Rubber Ring Scheduler`).
pub fn pretty_name(value: &str) -> String {
    let mut cleaned = String::new();
    let mut in_sep = false;
    for c in value.chars() {
        if c == '-' || c == '_' {
            if !in_sep {
                cleaned.push(' ');
            }
            in_sep = true;
        } else {
            in_sep = false;
            cleaned.push(c);
        }
    }
    let mut cleaned = cleaned.trim().to_string();
    if cleaned.to_lowercase().ends_with(" addon") {
        let keep = cleaned.chars().count() - 5;
        cleaned = format!(
            "{} Add-on",
            cleaned.chars().take(keep).collect::<String>().trim_end()
        );
    }
    // Python str.title(): upper-case the first letter of each run of letters, lower-case the rest.
    let mut titled = String::new();
    let mut prev_letter = false;
    for c in cleaned.chars() {
        if c.is_alphabetic() {
            if prev_letter {
                titled.extend(c.to_lowercase());
            } else {
                titled.extend(c.to_uppercase());
            }
            prev_letter = true;
        } else {
            titled.push(c);
            prev_letter = false;
        }
    }
    let titled = titled.replace("Add-On", "Add-on");
    if titled.is_empty() {
        "Add-on".into()
    } else {
        titled
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// types
// ---------------------------------------------------------------------------------------------------------------------

/// Type of a setting control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    /// Text input.
    Text,
    /// Password input (secret by default).
    Password,
    /// Number input.
    Number,
    /// Checkbox.
    Checkbox,
    /// Dropdown.
    Select,
    /// JSON object editor.
    Json,
    /// Editable table.
    List,
}

impl SettingKind {
    /// All kinds.
    pub const ALL: [SettingKind; 7] = [
        SettingKind::Text,
        SettingKind::Password,
        SettingKind::Number,
        SettingKind::Checkbox,
        SettingKind::Select,
        SettingKind::Json,
        SettingKind::List,
    ];

    /// The manifest spelling (`text`, `password`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            SettingKind::Text => "text",
            SettingKind::Password => "password",
            SettingKind::Number => "number",
            SettingKind::Checkbox => "checkbox",
            SettingKind::Select => "select",
            SettingKind::Json => "json",
            SettingKind::List => "list",
        }
    }

    /// Parses the manifest spelling.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// Type of a column in a `list` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnKind {
    /// Text.
    Text,
    /// Number.
    Number,
    /// Checkbox.
    Checkbox,
    /// Dropdown.
    Select,
    /// `HH:MM`.
    Time,
    /// `YYYY-MM-DD`.
    Date,
}

impl ColumnKind {
    /// The manifest spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            ColumnKind::Text => "text",
            ColumnKind::Number => "number",
            ColumnKind::Checkbox => "checkbox",
            ColumnKind::Select => "select",
            ColumnKind::Time => "time",
            ColumnKind::Date => "date",
        }
    }

    /// Parses the manifest spelling.
    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::Text,
            Self::Number,
            Self::Checkbox,
            Self::Select,
            Self::Time,
            Self::Date,
        ]
        .into_iter()
        .find(|k| k.as_str() == s)
    }
}

/// One `select` option.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectOption {
    /// Stored value (at most 100 characters).
    pub value: String,
    /// Shown text (at most 100 characters).
    pub label: String,
}

impl SelectOption {
    fn to_json(&self) -> Value {
        json!({"value": self.value, "label": self.label})
    }
}

/// A column of a `list` setting.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    /// Key within a row.
    pub key: String,
    /// Header text.
    pub label: String,
    /// Column type.
    pub kind: ColumnKind,
    /// Options of a `select` column.
    pub options: Vec<SelectOption>,
    /// `min` (scalar).
    pub min: Option<Value>,
    /// `max` (scalar).
    pub max: Option<Value>,
    /// `step` (scalar).
    pub step: Option<Value>,
    /// `max_length` (scalar).
    pub max_length: Option<Value>,
    /// Default cell value (scalar).
    pub default: Option<Value>,
    /// Placeholder (scalar).
    pub placeholder: Option<Value>,
}

impl Column {
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("key".into(), json!(self.key));
        m.insert("label".into(), json!(self.label));
        m.insert("type".into(), json!(self.kind.as_str()));
        if self.kind == ColumnKind::Select {
            m.insert(
                "options".into(),
                Value::Array(self.options.iter().map(SelectOption::to_json).collect()),
            );
        }
        for (name, value) in [
            ("min", &self.min),
            ("max", &self.max),
            ("step", &self.step),
            ("max_length", &self.max_length),
            ("default", &self.default),
            ("placeholder", &self.placeholder),
        ] {
            if let Some(v) = value {
                m.insert(name.into(), v.clone());
            }
        }
        Value::Object(m)
    }

    /// The column as a plain setting with a different label (used to coerce cells).
    fn as_setting(&self, label: String) -> Setting {
        Setting {
            key: self.key.clone(),
            label,
            kind: match self.kind {
                ColumnKind::Number => SettingKind::Number,
                ColumnKind::Checkbox => SettingKind::Checkbox,
                ColumnKind::Select => SettingKind::Select,
                _ => SettingKind::Text,
            },
            default: self.default.clone(),
            min: self.min.clone(),
            max: self.max.clone(),
            step: self.step.clone(),
            max_length: self.max_length.clone(),
            wide: None,
            placeholder: None,
            description: None,
            secret: false,
            options: self.options.clone(),
            columns: Vec::new(),
            max_rows: 100,
        }
    }
}

/// One control of the add-on's settings page.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    /// Config key.
    pub key: String,
    /// Label (at most 100 characters).
    pub label: String,
    /// Control type.
    pub kind: SettingKind,
    /// Default value (any JSON; `None` means `null`).
    pub default: Option<Value>,
    /// Lower bound of a number (kept as sent).
    pub min: Option<Value>,
    /// Upper bound of a number (kept as sent).
    pub max: Option<Value>,
    /// Step of a number (kept as sent).
    pub step: Option<Value>,
    /// Maximum text length (kept as sent; effective limit 1..=2048, default 512).
    pub max_length: Option<Value>,
    /// Whether the value is hidden from the browser (passwords default to `true`).
    pub secret: bool,
    /// Layout hint (kept as sent).
    pub wide: Option<Value>,
    /// Placeholder (kept as sent).
    pub placeholder: Option<Value>,
    /// Help text (kept as sent).
    pub description: Option<Value>,
    /// Options of a `select`.
    pub options: Vec<SelectOption>,
    /// Columns of a `list`.
    pub columns: Vec<Column>,
    /// Row limit of a `list` (1..=200).
    pub max_rows: usize,
}

impl Setting {
    /// The normalised JSON shown in the panel.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("key".into(), json!(self.key));
        m.insert("label".into(), json!(self.label));
        m.insert("type".into(), json!(self.kind.as_str()));
        fn put(m: &mut Map<String, Value>, name: &str, value: &Option<Value>) {
            if let Some(v) = value {
                m.insert(name.into(), v.clone());
            }
        }
        put(&mut m, "default", &self.default);
        put(&mut m, "min", &self.min);
        put(&mut m, "max", &self.max);
        put(&mut m, "step", &self.step);
        put(&mut m, "max_length", &self.max_length);
        if self.kind == SettingKind::Password {
            m.insert("secret".into(), Value::Bool(self.secret));
        }
        put(&mut m, "wide", &self.wide);
        if self.kind == SettingKind::Select {
            m.insert(
                "options".into(),
                Value::Array(self.options.iter().map(SelectOption::to_json).collect()),
            );
        }
        put(&mut m, "placeholder", &self.placeholder);
        put(&mut m, "description", &self.description);
        if self.kind == SettingKind::List {
            m.insert(
                "columns".into(),
                Value::Array(self.columns.iter().map(Column::to_json).collect()),
            );
            m.insert("max_rows".into(), json!(self.max_rows));
        }
        Value::Object(m)
    }

    fn label_or_key(&self) -> &str {
        if self.label.is_empty() {
            &self.key
        } else {
            &self.label
        }
    }
}

/// A button the add-on contributes.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// Action id.
    pub id: String,
    /// Button text (at most 100 characters).
    pub label: String,
    /// Tooltip / success message (at most 300 characters).
    pub description: String,
    /// Arguments handed to the add-on (at most 16, each at most 256 characters; never run by Rubber Ring).
    pub args: Vec<String>,
}

impl Action {
    /// The normalised JSON.
    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "label": self.label, "description": self.description, "args": self.args})
    }
}

/// A sanitised add-on registration: display name, description, settings and actions.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// Display name (at most 100 characters; `Add-on` when blank).
    pub name: String,
    /// Description (at most 500 characters).
    pub description: String,
    /// Valid settings in declared order.
    pub settings: Vec<Setting>,
    /// Valid actions in declared order.
    pub actions: Vec<Action>,
}

impl Manifest {
    /// Sanitises an add-on's `manifest` object.  Structural problems are errors; individual settings or
    /// actions that are invalid (bad key/type, duplicates, bad ranges, ...) are silently dropped, exactly
    /// like the Python host.
    pub fn parse(raw: &Value) -> Result<Manifest> {
        let Some(manifest) = raw.as_object() else {
            return Err(Error::new(
                "Add-on registration must contain a manifest object.",
            ));
        };
        let text = |key: &str, limit: usize| {
            pyval::truncate_chars(
                manifest
                    .get(key)
                    .map_or_else(String::new, pyval::to_str)
                    .trim(),
                limit,
            )
        };
        let name = text("name", 100);
        let description = text("description", 500);
        let default_list = Value::Array(Vec::new());
        let raw_settings = manifest.get("settings").unwrap_or(&default_list);
        let raw_actions = manifest.get("actions").unwrap_or(&default_list);
        let raw_settings = match raw_settings {
            Value::Array(items) if items.len() <= MAX_SETTINGS => items,
            _ => {
                return Err(Error::new(format!(
                    "Add-on settings must be a list of at most {MAX_SETTINGS} controls."
                )))
            }
        };
        let raw_actions = match raw_actions {
            Value::Array(items) if items.len() <= MAX_ACTIONS => items,
            _ => {
                return Err(Error::new(format!(
                    "Add-on actions must be a list of at most {MAX_ACTIONS} actions."
                )))
            }
        };

        let mut settings: Vec<Setting> = Vec::new();
        for item in raw_settings {
            if let Some(setting) = parse_setting(item) {
                if !settings.iter().any(|s| s.key == setting.key) {
                    settings.push(setting);
                }
            }
        }
        let mut actions: Vec<Action> = Vec::new();
        for item in raw_actions {
            if let Some(action) = parse_action(item) {
                if !actions.iter().any(|a| a.id == action.id) {
                    actions.push(action);
                }
            }
        }
        Ok(Manifest {
            name: if name.is_empty() {
                "Add-on".into()
            } else {
                name
            },
            description,
            settings,
            actions,
        })
    }

    /// `{"name", "description", "settings", "actions"}` as stored/shown after sanitising.
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "settings": self.settings.iter().map(Setting::to_json).collect::<Vec<_>>(),
            "actions": self.actions.iter().map(Action::to_json).collect::<Vec<_>>(),
        })
    }

    /// The setting with this key.
    pub fn setting(&self, key: &str) -> Option<&Setting> {
        self.settings.iter().find(|s| s.key == key)
    }

    /// The action with this id.
    pub fn action(&self, id: &str) -> Option<&Action> {
        self.actions.iter().find(|a| a.id == id)
    }
}

impl Default for Manifest {
    fn default() -> Self {
        Manifest {
            name: "Add-on".into(),
            description: String::new(),
            settings: Vec::new(),
            actions: Vec::new(),
        }
    }
}

macro_rules! serialize_via_json {
    ($($t:ty),*) => {$(
        impl Serialize for $t {
            fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
                self.to_json().serialize(serializer)
            }
        }
    )*};
}
serialize_via_json!(Manifest, Setting, Action, Column);

fn scalar(raw: &Map<String, Value>, key: &str) -> Option<Value> {
    raw.get(key)
        .filter(|v| matches!(v, Value::String(_) | Value::Number(_) | Value::Bool(_)))
        .cloned()
}

fn clean_options(options: &[Value], limit: usize) -> Vec<SelectOption> {
    options
        .iter()
        .filter_map(|option| {
            let option = option.as_object()?;
            let value = option.get("value")?;
            Some(SelectOption {
                value: pyval::truncate_chars(&pyval::to_str(value), 100),
                label: pyval::truncate_chars(
                    &pyval::to_str(option.get("label").unwrap_or(value)),
                    100,
                ),
            })
        })
        .take(limit)
        .collect()
}

fn parse_columns(raw: Option<&Value>) -> Vec<Column> {
    let Some(Value::Array(items)) = raw else {
        return Vec::new();
    };
    if items.is_empty() || items.len() > MAX_COLUMNS {
        return Vec::new();
    }
    let mut columns: Vec<Column> = Vec::new();
    for item in items {
        let Some(item) = item.as_object() else {
            return Vec::new();
        };
        let key = item.get("key").map_or_else(String::new, pyval::to_str);
        let kind_text = item
            .get("type")
            .map_or_else(|| "text".to_string(), pyval::to_str);
        let Some(kind) = ColumnKind::parse(&kind_text) else {
            return Vec::new();
        };
        if !is_valid_setting_key(&key) || columns.iter().any(|c| c.key == key) {
            return Vec::new();
        }
        let label = pyval::truncate_chars(
            &item.get("label").map_or_else(|| key.clone(), pyval::to_str),
            60,
        );
        let mut options = Vec::new();
        if kind == ColumnKind::Select {
            if let Some(Value::Array(raw_options)) = item.get("options") {
                options = clean_options(raw_options, 50);
            }
            if options.is_empty() {
                return Vec::new();
            }
        }
        columns.push(Column {
            key,
            label,
            kind,
            options,
            min: scalar(item, "min"),
            max: scalar(item, "max"),
            step: scalar(item, "step"),
            max_length: scalar(item, "max_length"),
            default: scalar(item, "default"),
            placeholder: scalar(item, "placeholder"),
        });
    }
    columns
}

fn parse_setting(raw: &Value) -> Option<Setting> {
    let raw = raw.as_object()?;
    let key = raw.get("key").map_or_else(String::new, pyval::to_str);
    let kind_text = raw
        .get("type")
        .map_or_else(|| "text".to_string(), pyval::to_str);
    let kind = SettingKind::parse(&kind_text)?;
    if !is_valid_setting_key(&key) {
        return None;
    }
    let label = pyval::truncate_chars(
        &raw.get("label").map_or_else(|| key.clone(), pyval::to_str),
        100,
    );
    let mut setting = Setting {
        key,
        label,
        kind,
        default: raw.get("default").cloned(),
        min: raw.get("min").cloned(),
        max: raw.get("max").cloned(),
        step: raw.get("step").cloned(),
        max_length: raw.get("max_length").cloned(),
        secret: false,
        wide: raw.get("wide").cloned(),
        placeholder: raw.get("placeholder").cloned(),
        description: raw.get("description").cloned(),
        options: Vec::new(),
        columns: Vec::new(),
        max_rows: 100,
    };
    match kind {
        SettingKind::Select => {
            let Some(Value::Array(options)) = raw.get("options") else {
                return None;
            };
            if options.is_empty() || options.len() > 50 {
                return None;
            }
            setting.options = clean_options(options, usize::MAX);
            if setting.options.is_empty() {
                return None;
            }
        }
        SettingKind::List => {
            setting.columns = parse_columns(raw.get("columns"));
            if setting.columns.is_empty() {
                return None;
            }
            setting.max_rows = raw
                .get("max_rows")
                .map_or(Some(100), |v| pyval::to_int(v).ok())
                .map_or(100, |n| n.clamp(1, MAX_LIST_ROWS as i64) as usize);
            if !matches!(setting.default, Some(Value::Array(_))) {
                setting.default = Some(Value::Array(Vec::new()));
            }
        }
        SettingKind::Number => {
            let bound = |key: &str, default: f64| match raw.get(key) {
                None => Some(default),
                Some(v) => pyval::to_float(v).ok(),
            };
            let (min, max) = (bound("min", -1e12)?, bound("max", 1e12)?);
            if min > max {
                return None;
            }
        }
        _ => {}
    }
    if kind == SettingKind::Password {
        setting.secret = raw.get("secret").is_none_or(pyval::truthy);
    }
    Some(setting)
}

fn parse_action(raw: &Value) -> Option<Action> {
    let raw = raw.as_object()?;
    let id = raw.get("id").map_or_else(String::new, pyval::to_str);
    if !is_valid_action_id(&id) {
        return None;
    }
    let args = match raw.get("args") {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > 16 {
                return None;
            }
            let mut args = Vec::new();
            for item in items {
                match item {
                    Value::String(s) if s.chars().count() <= 256 => args.push(s.clone()),
                    _ => return None,
                }
            }
            args
        }
        Some(_) => return None,
    };
    let label = pyval::truncate_chars(
        &raw.get("label").map_or_else(|| id.clone(), pyval::to_str),
        100,
    );
    let description = pyval::truncate_chars(
        &raw.get("description")
            .map_or_else(String::new, pyval::to_str),
        300,
    );
    Some(Action {
        id,
        label,
        description,
        args,
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// config values
// ---------------------------------------------------------------------------------------------------------------------

/// Size in bytes of `json.dumps(value, ensure_ascii=False)` (Python separators `, ` and `: `).
fn py_dumps_len(value: &Value) -> usize {
    match value {
        Value::Array(items) => {
            2 + items.iter().map(py_dumps_len).sum::<usize>() + 2 * items.len().saturating_sub(1)
        }
        Value::Object(map) => {
            2 + map
                .iter()
                .map(|(k, v)| serde_json::to_string(k).map_or(0, |s| s.len()) + 2 + py_dumps_len(v))
                .sum::<usize>()
                + 2 * map.len().saturating_sub(1)
        }
        other => serde_json::to_string(other).map_or(0, |s| s.len()),
    }
}

fn is_clock(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && b[..2].iter().chain(&b[3..]).all(u8::is_ascii_digit)
        && (b[0] < b'2' || (b[0] == b'2' && b[1] <= b'3'))
        && b[3] <= b'5'
}

fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

fn number_to_value(number: f64, integral: bool) -> Value {
    if integral && number.is_finite() && number.fract() == 0.0 && number.abs() < 9.0e18 {
        Value::from(number as i64)
    } else {
        serde_json::Number::from_f64(number).map_or(Value::Null, Value::Number)
    }
}

/// Validates and normalises one value for a setting (Python `_coerce_setting`): booleans accept
/// true/false/1/0/yes/no/on/off strings, numbers are range-checked, selects must be an option, `json` is an
/// object (text is parsed), `list` is a list of row objects (text is parsed), everything else is text.
pub fn coerce_setting(value: &Value, setting: &Setting) -> Result<Value> {
    let label = setting.label_or_key().to_string();
    match setting.kind {
        SettingKind::Checkbox => match value {
            Value::Bool(_) => Ok(value.clone()),
            Value::String(s) => match s.trim().to_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => Ok(Value::Bool(true)),
                "false" | "0" | "no" | "off" | "" => Ok(Value::Bool(false)),
                _ => Err(Error::new(format!("{label} must be true or false."))),
            },
            _ => Err(Error::new(format!("{label} must be true or false."))),
        },
        SettingKind::Number => {
            let number = pyval::to_float(value)
                .map_err(|_| Error::new(format!("{label} must be a number.")))?;
            let bound = |v: &Option<Value>, default: f64| match v {
                None => Ok(default),
                Some(v) => pyval::to_float(v).map_err(Error::new),
            };
            let minimum = bound(&setting.min, -1e12)?;
            let maximum = bound(&setting.max, 1e12)?;
            if !(minimum <= number && number <= maximum) {
                return Err(Error::new(format!(
                    "{label} must be between {} and {}.",
                    pyval::fmt_g(minimum),
                    pyval::fmt_g(maximum)
                )));
            }
            let step = bound(&setting.step, 1.0)?;
            Ok(number_to_value(number, step == 1.0))
        }
        SettingKind::Select => {
            let value = pyval::to_str(value);
            if setting.options.iter().any(|o| o.value == value) {
                Ok(Value::String(value))
            } else {
                Err(Error::new(format!("Invalid option for {label}.")))
            }
        }
        SettingKind::Json => {
            let parsed = if let Value::String(text) = value {
                if text.len() > MAX_JSON_BYTES {
                    return Err(Error::new(format!("{label} is too large.")));
                }
                let source = if text.is_empty() { "{}" } else { text.as_str() };
                serde_json::from_str::<Value>(source)
                    .map_err(|_| Error::new(format!("{label} must contain valid JSON.")))?
            } else {
                value.clone()
            };
            if !parsed.is_object() {
                return Err(Error::new(format!("{label} must be a JSON object.")));
            }
            if py_dumps_len(&parsed) > MAX_JSON_BYTES {
                return Err(Error::new(format!("{label} is too large.")));
            }
            Ok(parsed)
        }
        SettingKind::List => {
            let rows = if let Value::String(text) = value {
                let source = if text.is_empty() { "[]" } else { text.as_str() };
                serde_json::from_str::<Value>(source)
                    .map_err(|_| Error::new(format!("{label} must contain a valid list.")))?
            } else {
                value.clone()
            };
            let Value::Array(rows) = rows else {
                return Err(Error::new(format!("{label} must be a list.")));
            };
            if rows.len() > setting.max_rows {
                return Err(Error::new(format!(
                    "{label} may have at most {} rows.",
                    setting.max_rows
                )));
            }
            let clean: Vec<Value> = rows
                .iter()
                .enumerate()
                .map(|(index, row)| coerce_row(row, &setting.columns, index + 1))
                .collect::<Result<_>>()?;
            let clean = Value::Array(clean);
            if py_dumps_len(&clean) > MAX_LIST_BYTES {
                return Err(Error::new(format!("{label} is too large.")));
            }
            Ok(clean)
        }
        SettingKind::Text | SettingKind::Password => {
            let text = pyval::to_str(value);
            let limit = match &setting.max_length {
                None => 512,
                Some(v) => pyval::to_int(v).map_err(Error::new)?.clamp(1, 2048),
            };
            if text.chars().count() as i64 > limit {
                return Err(Error::new(format!("{label} is too long.")));
            }
            Ok(Value::String(text))
        }
    }
}

fn coerce_row(row: &Value, columns: &[Column], number: usize) -> Result<Value> {
    let Some(row) = row.as_object() else {
        return Err(Error::new(format!("Row {number} must be an object.")));
    };
    let mut clean = Map::new();
    for column in columns {
        let fallback = column.default.clone().unwrap_or_else(|| {
            if column.kind == ColumnKind::Checkbox {
                Value::Bool(false)
            } else {
                Value::String(String::new())
            }
        });
        let value = row.get(&column.key).cloned().unwrap_or(fallback);
        let label = format!(
            "{} (row {number})",
            if column.label.is_empty() {
                &column.key
            } else {
                &column.label
            }
        );
        let cell = match column.kind {
            ColumnKind::Time => {
                let text = pyval::to_str(&value).trim().to_string();
                if !text.is_empty() && !is_clock(&text) {
                    return Err(Error::new(format!("{label} must look like 14:30.")));
                }
                Value::String(text)
            }
            ColumnKind::Date => {
                let text = pyval::to_str(&value).trim().to_string();
                if !text.is_empty() && !is_date(&text) {
                    return Err(Error::new(format!(
                        "{label} must be a date like 2026-12-31."
                    )));
                }
                Value::String(text)
            }
            ColumnKind::Number if value == Value::String(String::new()) => {
                column.default.clone().unwrap_or_else(|| json!(0))
            }
            _ => coerce_setting(&value, &column.as_setting(label))?,
        };
        clean.insert(column.key.clone(), cell);
    }
    Ok(Value::Object(clean))
}

/// The defaults of every setting (`null` where none was declared), in declared order.
pub fn defaults(manifest: &Manifest) -> Map<String, Value> {
    manifest
        .settings
        .iter()
        .map(|s| (s.key.clone(), s.default.clone().unwrap_or(Value::Null)))
        .collect()
}

/// Defaults overlaid with the persisted config (the config an add-on is handed).  Keys that are no longer
/// in the schema are kept.
pub fn merge_with_defaults(manifest: &Manifest, stored: &Map<String, Value>) -> Map<String, Value> {
    let mut config = defaults(manifest);
    for (key, value) in stored {
        config.insert(key.clone(), value.clone());
    }
    config
}

/// Adds the default of every setting that `config` lacks; `true` when something was added (so the caller
/// should persist).
pub fn fill_missing_defaults(manifest: &Manifest, config: &mut Map<String, Value>) -> bool {
    let mut changed = false;
    for setting in &manifest.settings {
        if !config.contains_key(&setting.key) {
            config.insert(
                setting.key.clone(),
                setting.default.clone().unwrap_or(Value::Null),
            );
            changed = true;
        }
    }
    changed
}

/// Result of [`apply_settings`].
#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    /// The complete new config (defaults, stored values and the accepted changes).
    pub config: Map<String, Value>,
    /// Whether any value differs from what was stored.
    pub changed: bool,
}

/// `save_config` without I/O.  `payload` is `{"settings": {...}}` or the bare settings object; unknown keys
/// are ignored, a blank value for a secret setting keeps the stored secret, every other value is coerced
/// with [`coerce_setting`].  Nothing is applied when any value is invalid.
pub fn apply_settings(
    manifest: &Manifest,
    stored: &Map<String, Value>,
    payload: &Value,
) -> Result<Applied> {
    let Some(payload) = payload.as_object() else {
        return Err(Error::new("Add-on settings must be an object."));
    };
    let mut config = merge_with_defaults(manifest, stored);
    let values = match payload.get("settings") {
        None => payload,
        Some(Value::Object(values)) => values,
        Some(_) => return Err(Error::new("settings must be an object")),
    };
    let mut changed = false;
    for (key, value) in values {
        let Some(setting) = manifest.setting(key) else {
            continue;
        };
        if setting.secret && pyval::to_str(value).is_empty() {
            continue;
        }
        let normalized = coerce_setting(value, setting)?;
        if config
            .get(key)
            .is_none_or(|old| !pyval::py_eq(old, &normalized))
        {
            changed = true;
        }
        config.insert(key.clone(), normalized);
    }
    Ok(Applied { config, changed })
}

/// Validates a settings payload against the manifest defaults and returns the full config
/// (`apply_settings` with nothing stored).
pub fn validate_config(manifest: &Manifest, payload: &Value) -> Result<Value> {
    apply_settings(manifest, &Map::new(), payload).map(|applied| Value::Object(applied.config))
}

/// Whether a config key looks like a secret even without a schema (`password`, `token`, `secret`,
/// `api_key`, `client_secret` anywhere in the name).
pub fn looks_secret(key: &str) -> bool {
    let key = key.to_lowercase();
    ["password", "token", "secret", "api_key", "client_secret"]
        .iter()
        .any(|marker| key.contains(marker))
}

/// Config for the panel: every secret value (schema `secret`, or a secret-looking key) is replaced by `""`
/// and `<key>_set` tells whether a value exists.  Non-objects are returned unchanged.
pub fn redact(manifest: &Manifest, config: &Value) -> Value {
    let Some(map) = config.as_object() else {
        return config.clone();
    };
    let mut result = map.clone();
    for (key, value) in map {
        let secret = looks_secret(key) || manifest.setting(key).is_some_and(|s| s.secret);
        if secret {
            result.insert(key.clone(), Value::String(String::new()));
            result.insert(format!("{key}_set"), Value::Bool(pyval::truthy(value)));
        }
    }
    Value::Object(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> Manifest {
        Manifest::parse(&json!({
            "name": "Demo Add-on",
            "description": "Controls contributed by the add-on process.",
            "settings": [
                {"key": "host", "label": "Host", "type": "text", "default": "localhost"},
                {"key": "port", "label": "Port", "type": "number", "default": 1234, "min": 1, "max": 65535},
                {"key": "password", "label": "Password", "type": "password", "default": "", "secret": true},
                {"key": "enabled", "label": "Enabled", "type": "checkbox", "default": true},
                {"key": "rules", "label": "Rules", "type": "json", "default": {}},
            ],
            "actions": [{"id": "setup", "label": "Setup", "args": ["--setup"]}],
        }))
        .unwrap()
    }

    fn list_manifest() -> Manifest {
        Manifest::parse(&json!({"name": "Lists", "settings": [{"key": "rows", "label": "Rows", "type": "list", "default": [], "max_rows": 3, "columns": [
            {"key": "title", "label": "Title", "type": "text", "max_length": 5},
            {"key": "at", "label": "At", "type": "time"},
            {"key": "day", "label": "Day", "type": "date"},
            {"key": "n", "label": "N", "type": "number", "min": 0, "max": 9},
            {"key": "kind", "label": "Kind", "type": "select", "options": [{"value": "a", "label": "A"}, {"value": "b", "label": "B"}], "default": "a"},
            {"key": "on", "label": "On", "type": "checkbox", "default": true},
        ]}], "actions": []}))
        .unwrap()
    }

    fn save(m: &Manifest, stored: &Map<String, Value>, v: Value) -> Result<Applied> {
        apply_settings(m, stored, &v)
    }

    #[test]
    fn protocol_constants_match_the_documented_values() {
        assert_eq!(API_VERSION, 1);
        assert_eq!(TOKEN_HEADER, "X-Rubber-Ring-Addon-Token");
        assert_eq!(
            (
                HEARTBEAT_TIMEOUT_SECONDS,
                CONNECTION_TIMEOUT_SECONDS,
                POLL_WAIT_SECONDS,
                ACTION_TIMEOUT_SECONDS
            ),
            (12.0, 20.0, 10.0, 30.0)
        );
        assert_eq!(
            (
                MAX_LOG_BYTES,
                MAX_QUEUED_MESSAGES,
                MAX_LIST_ROWS,
                MAX_LIST_BYTES
            ),
            (65536, 64, 200, 65536)
        );
        assert_eq!(BAD_ID_MESSAGE, "The add-on id must be 1-64 characters: lowercase letters, digits and '-', starting with a letter or digit.");
    }

    #[test]
    fn ids() {
        for ok in ["a", "0", "demo-addon", "a-", &"a".repeat(64)] {
            assert!(is_valid_addon_id(ok), "{ok}");
        }
        for bad in [
            "",
            "-a",
            "_a",
            "Bad ID",
            "A",
            "a_b",
            "ä",
            &"a".repeat(65),
            "a\n",
            "a b",
        ] {
            assert!(!is_valid_addon_id(bad), "{bad:?}");
        }
        assert!(
            is_valid_setting_key("a_1")
                && !is_valid_setting_key("1a")
                && !is_valid_setting_key("A")
                && !is_valid_setting_key(&"a".repeat(49))
                && is_valid_setting_key(&"a".repeat(48))
        );
        assert!(
            is_valid_action_id("test-connection")
                && !is_valid_action_id("-x")
                && !is_valid_action_id(&"a".repeat(49))
        );
        assert_eq!(slug("RubberRingScheduler"), "rubber-ring-scheduler");
        assert_eq!(slug("  My_Add on!! "), "my-add-on");
        assert_eq!(slug("!!!"), "addon");
        assert_eq!(slug("OBSCompanion2"), "obscompanion2");
        assert_eq!(pretty_name("demo-addon"), "Demo Add-on");
        assert_eq!(
            pretty_name("rubber-ring_scheduler"),
            "Rubber Ring Scheduler"
        );
        assert_eq!(pretty_name("--"), "Add-on");
    }

    #[test]
    fn manifest_is_sanitised_like_python() {
        let m = demo();
        assert_eq!(m.name, "Demo Add-on");
        let keys: Vec<&str> = m.settings.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["host", "port", "password", "enabled", "rules"]);
        assert_eq!(m.actions[0].id, "setup");
        assert_eq!(m.actions[0].args, ["--setup"]);
        assert_eq!(m.actions[0].description, "");
        let json = m.to_json();
        assert_eq!(
            json["settings"][2],
            json!({"key": "password", "label": "Password", "type": "password", "default": "", "secret": true})
        );
        assert_eq!(
            json["settings"][1],
            json!({"key": "port", "label": "Port", "type": "number", "default": 1234, "min": 1, "max": 65535})
        );
        assert_eq!(serde_json::to_value(&m).unwrap(), json);
    }

    #[test]
    fn structural_errors() {
        let err = |v: Value| Manifest::parse(&v).unwrap_err().to_string();
        assert_eq!(
            err(json!("nope")),
            "Add-on registration must contain a manifest object."
        );
        assert_eq!(
            err(json!(null)),
            "Add-on registration must contain a manifest object."
        );
        assert_eq!(
            err(json!({"settings": "x"})),
            "Add-on settings must be a list of at most 64 controls."
        );
        assert_eq!(
            err(json!({"settings": null})),
            "Add-on settings must be a list of at most 64 controls."
        );
        let many: Vec<Value> = (0..65).map(|i| json!({"key": format!("k{i}")})).collect();
        assert_eq!(
            err(json!({"settings": many})),
            "Add-on settings must be a list of at most 64 controls."
        );
        let many: Vec<Value> = (0..33).map(|i| json!({"id": format!("a{i}")})).collect();
        assert_eq!(
            err(json!({"actions": many})),
            "Add-on actions must be a list of at most 32 actions."
        );
        assert_eq!(
            err(json!({"actions": {}})),
            "Add-on actions must be a list of at most 32 actions."
        );
        let ok64: Vec<Value> = (0..64).map(|i| json!({"key": format!("k{i}")})).collect();
        assert_eq!(
            Manifest::parse(&json!({"settings": ok64}))
                .unwrap()
                .settings
                .len(),
            64
        );
    }

    #[test]
    fn name_and_description_limits() {
        let m = Manifest::parse(&json!({"name": "  ", "description": "d".repeat(600)})).unwrap();
        assert_eq!(m.name, "Add-on");
        assert_eq!(m.description.len(), 500);
        let m = Manifest::parse(&json!({"name": "é".repeat(150)})).unwrap();
        assert_eq!(m.name.chars().count(), 100);
        assert_eq!(Manifest::parse(&json!({})).unwrap(), Manifest::default());
        assert_eq!(Manifest::parse(&json!({"name": 5})).unwrap().name, "5");
    }

    #[test]
    fn invalid_settings_are_dropped_not_fatal() {
        let m = Manifest::parse(&json!({"settings": [
            "x", 5, null, {},
            {"key": "Bad"}, {"key": "1bad"}, {"key": "ok", "type": "weird"},
            {"key": "dup"}, {"key": "dup", "type": "number"},
            {"key": "sel", "type": "select"}, {"key": "sel2", "type": "select", "options": []}, {"key": "sel3", "type": "select", "options": [{"label": "no value"}, 5]},
            {"key": "sel4", "type": "select", "options": [{"value": "a"}]},
            {"key": "num", "type": "number", "min": 5, "max": 1},
            {"key": "num2", "type": "number", "min": "abc"},
            {"key": "num3", "type": "number", "min": null},
            {"key": "lst", "type": "list"}, {"key": "lst2", "type": "list", "columns": []},
            {"key": "lst3", "type": "list", "columns": [{"key": "a", "type": "weird"}]},
            {"key": "lst4", "type": "list", "columns": [{"key": "a"}, {"key": "a"}]},
            {"key": "lst5", "type": "list", "columns": [{"key": "a", "type": "select"}]},
            {"key": "lst6", "type": "list", "columns": ["x"]},
            {"key": "fine", "type": "number", "min": "1", "max": "10"},
        ]})).unwrap();
        let keys: Vec<&str> = m.settings.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["dup", "sel4", "fine"]);
        assert_eq!(m.settings[0].kind, SettingKind::Text, "first dup wins");
        assert_eq!(
            m.settings[1].options[0],
            SelectOption {
                value: "a".into(),
                label: "a".into()
            }
        );
    }

    #[test]
    fn long_strings_and_option_limits() {
        let options: Vec<Value> = (0..60).map(|i| json!({"value": format!("v{i}")})).collect();
        let m = Manifest::parse(
            &json!({"settings": [{"key": "s", "type": "select", "options": options}]}),
        )
        .unwrap();
        assert!(m.settings.is_empty(), "more than 50 options is invalid");
        let options: Vec<Value> = (0..50)
            .map(|i| json!({"value": "x".repeat(150) + &i.to_string(), "label": "l".repeat(150)}))
            .collect();
        let m = Manifest::parse(&json!({"settings": [{"key": "s", "label": "L".repeat(150), "type": "select", "options": options}]})).unwrap();
        assert_eq!(m.settings[0].label.len(), 100);
        assert_eq!(m.settings[0].options[0].value.len(), 100);
        assert_eq!(m.settings[0].options[0].label.len(), 100);
        let m = Manifest::parse(&json!({"settings": [{"key": "s", "type": "select", "options": [{"value": 5, "label": 6}]}]})).unwrap();
        assert_eq!(
            m.settings[0].options[0],
            SelectOption {
                value: "5".into(),
                label: "6".into()
            }
        );
    }

    #[test]
    fn list_defaults_and_max_rows() {
        let m = Manifest::parse(&json!({"settings": [{"key": "a", "type": "list", "default": 5, "max_rows": 9999, "columns": [{"key": "c"}]},
            {"key": "b", "type": "list", "max_rows": "x", "columns": [{"key": "c"}]},
            {"key": "c", "type": "list", "max_rows": 0, "columns": [{"key": "c"}]},
            {"key": "d", "type": "list", "max_rows": "7", "default": [{"c": "x"}], "columns": [{"key": "c"}]}]})).unwrap();
        assert_eq!(
            m.settings.iter().map(|s| s.max_rows).collect::<Vec<_>>(),
            [200, 100, 1, 7]
        );
        assert_eq!(m.settings[0].default, Some(json!([])));
        assert_eq!(m.settings[3].default, Some(json!([{"c": "x"}])));
        let many: Vec<Value> = (0..13).map(|i| json!({"key": format!("c{i}")})).collect();
        let m =
            Manifest::parse(&json!({"settings": [{"key": "a", "type": "list", "columns": many}]}))
                .unwrap();
        assert!(m.settings.is_empty(), "more than 12 columns is invalid");
    }

    #[test]
    fn column_props_keep_only_scalars() {
        let m = Manifest::parse(&json!({"settings": [{"key": "a", "type": "list", "columns": [{"key": "c", "label": "x".repeat(80), "type": "number", "min": 0, "max": [1], "default": 5, "placeholder": {"a": 1}, "step": 0.5, "unknown": 1}]}]})).unwrap();
        let column = &m.settings[0].columns[0];
        assert_eq!(column.label.len(), 60);
        assert_eq!(
            (
                column.min.clone(),
                column.max.clone(),
                column.default.clone(),
                column.placeholder.clone(),
                column.step.clone()
            ),
            (Some(json!(0)), None, Some(json!(5)), None, Some(json!(0.5)))
        );
    }

    #[test]
    fn password_secret_flag_and_other_types_drop_it() {
        let m = Manifest::parse(&json!({"settings": [
            {"key": "p1", "type": "password"},
            {"key": "p2", "type": "password", "secret": false},
            {"key": "t", "type": "text", "secret": true},
        ]}))
        .unwrap();
        assert_eq!(
            (
                m.settings[0].secret,
                m.settings[1].secret,
                m.settings[2].secret
            ),
            (true, false, false)
        );
        assert_eq!(m.to_json()["settings"][0]["secret"], true);
        assert!(m.to_json()["settings"][2].get("secret").is_none());
    }

    #[test]
    fn actions_are_validated() {
        let m = Manifest::parse(&json!({"actions": [
            {"id": "ok", "label": "Ok", "description": "d", "args": ["--a", "b"]},
            {"id": "ok"}, {"id": "Bad"}, {"id": "args-not-list", "args": "x"},
            {"id": "args-not-str", "args": [1]}, {"id": "too-many", "args": vec!["a"; 17]},
            {"id": "long-arg", "args": ["a".repeat(257)]}, "x", {"label": "no id"},
            {"id": "plain"},
        ]}))
        .unwrap();
        let ids: Vec<&str> = m.actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["ok", "plain"]);
        assert_eq!(m.actions[1].label, "plain");
        assert_eq!(m.action("ok").unwrap().args, ["--a", "b"]);
        assert!(
            Manifest::parse(&json!({"actions": [{"id": "x", "args": vec!["a"; 16]}]}))
                .unwrap()
                .actions
                .len()
                == 1
        );
        assert_eq!(
            m.to_json()["actions"][0],
            json!({"id": "ok", "label": "Ok", "description": "d", "args": ["--a", "b"]})
        );
    }

    #[test]
    fn defaults_and_merge() {
        let m = demo();
        let d = defaults(&m);
        assert_eq!(
            d.keys().collect::<Vec<_>>(),
            ["host", "port", "password", "enabled", "rules"]
        );
        assert_eq!(d["port"], 1234);
        let mut stored = Map::new();
        stored.insert("host".into(), json!("example"));
        stored.insert("legacy".into(), json!(1));
        let merged = merge_with_defaults(&m, &stored);
        assert_eq!(merged["host"], "example");
        assert_eq!(merged["legacy"], 1);
        assert_eq!(merged["port"], 1234);
        let mut config = stored.clone();
        assert!(fill_missing_defaults(&m, &mut config));
        assert!(!fill_missing_defaults(&m, &mut config));
        assert_eq!(config["enabled"], true);
        let no_default = Manifest::parse(&json!({"settings": [{"key": "x"}]})).unwrap();
        assert_eq!(defaults(&no_default)["x"], Value::Null);
    }

    #[test]
    fn secret_is_preserved_if_blank_and_redacted_from_panel() {
        let m = demo();
        let first = save(
            &m,
            &Map::new(),
            json!({"settings": {"password": "hidden-secret", "host": "127.0.0.1"}}),
        )
        .unwrap();
        assert!(first.changed);
        let public = redact(&m, &Value::Object(first.config.clone()));
        assert_eq!(public["host"], "127.0.0.1");
        assert_eq!(public["password"], "");
        assert_eq!(public["password_set"], true);
        let second = save(&m, &first.config, json!({"settings": {"password": ""}})).unwrap();
        assert_eq!(second.config["password"], "hidden-secret");
        assert!(!second.changed);
        assert_eq!(
            redact(&m, &Value::Object(second.config))["password_set"],
            true
        );
    }

    #[test]
    fn secret_is_redacted_even_without_a_schema() {
        let empty = Manifest::default();
        let public = redact(
            &empty,
            &json!({"api_key": "k", "Twitch_Token": "", "client_secret": "x", "host": "h", "my_password_hint": 0}),
        );
        assert_eq!(public["api_key"], "");
        assert_eq!(public["api_key_set"], true);
        assert_eq!(public["Twitch_Token_set"], false);
        assert_eq!(public["client_secret_set"], true);
        assert_eq!(public["my_password_hint_set"], false);
        assert_eq!(public["host"], "h");
        assert!(public.get("host_set").is_none());
        assert_eq!(redact(&empty, &json!([1])), json!([1]));
    }

    #[test]
    fn numeric_setting_is_validated() {
        let m = demo();
        let e = save(&m, &Map::new(), json!({"settings": {"port": 70000}}))
            .unwrap_err()
            .to_string();
        assert!(e.contains("between 1 and 65535"), "{e}");
        assert_eq!(e, "Port must be between 1 and 65535.");
        assert_eq!(
            save(&m, &Map::new(), json!({"port": "8080"}))
                .unwrap()
                .config["port"],
            8080
        );
        assert_eq!(
            save(&m, &Map::new(), json!({"port": 80.0})).unwrap().config["port"],
            80
        );
        assert_eq!(
            save(&m, &Map::new(), json!({"port": 80.5})).unwrap().config["port"],
            80.5
        );
        assert_eq!(
            save(&m, &Map::new(), json!({"port": "x"}))
                .unwrap_err()
                .to_string(),
            "Port must be a number."
        );
        assert_eq!(
            save(&m, &Map::new(), json!({"port": null}))
                .unwrap_err()
                .to_string(),
            "Port must be a number."
        );
        assert!(save(&m, &Map::new(), json!({"port": "nan"})).is_err());
        let step = Manifest::parse(
            &json!({"settings": [{"key": "f", "type": "number", "step": 0.1, "min": 0, "max": 1}]}),
        )
        .unwrap();
        let out = save(&step, &Map::new(), json!({"f": 1})).unwrap();
        assert!(
            out.config["f"].is_f64() && out.config["f"] == 1.0,
            "non-unit step keeps a float"
        );
    }

    #[test]
    fn json_setting_requires_valid_object() {
        let m = demo();
        let e = |v: Value| {
            save(&m, &Map::new(), json!({"settings": {"rules": v}}))
                .unwrap_err()
                .to_string()
        };
        assert!(e(json!("{oops")).contains("valid JSON"));
        assert!(e(json!("[]")).contains("JSON object"));
        assert!(e(json!(5)).contains("JSON object"));
        assert_eq!(e(json!("x".repeat(17 * 1024))), "Rules is too large.");
        let big: Vec<String> = (0..2000).map(|i| format!("k{i}")).collect();
        assert_eq!(e(json!({"a": big})), "Rules is too large.");
        let saved = save(
            &m,
            &Map::new(),
            json!({"settings": {"rules": {"stream_started": {"priority": "high"}}}}),
        )
        .unwrap();
        assert_eq!(saved.config["rules"]["stream_started"]["priority"], "high");
        let from_text = save(
            &m,
            &Map::new(),
            json!({"settings": {"rules": "{\"a\": 1}"}}),
        )
        .unwrap();
        assert_eq!(from_text.config["rules"], json!({"a": 1}));
        assert_eq!(
            save(&m, &Map::new(), json!({"settings": {"rules": ""}}))
                .unwrap()
                .config["rules"],
            json!({})
        );
    }

    #[test]
    fn checkbox_text_and_select() {
        let m = Manifest::parse(&json!({"settings": [
            {"key": "c", "type": "checkbox", "label": "C"},
            {"key": "t", "type": "text", "max_length": 3, "label": "T"},
            {"key": "s", "type": "select", "label": "S", "options": [{"value": "a"}, {"value": "true"}]},
            {"key": "d", "type": "text"},
        ]})).unwrap();
        let ok = |v: Value| save(&m, &Map::new(), v).unwrap().config;
        let err = |v: Value| save(&m, &Map::new(), v).unwrap_err().to_string();
        for (input, want) in [
            (json!("Yes"), true),
            (json!(" on "), true),
            (json!("0"), false),
            (json!(""), false),
            (json!(true), true),
        ] {
            assert_eq!(ok(json!({"c": input.clone()}))["c"], want, "{input}");
        }
        assert_eq!(err(json!({"c": "maybe"})), "C must be true or false.");
        assert_eq!(err(json!({"c": 1})), "C must be true or false.");
        assert_eq!(err(json!({"c": null})), "C must be true or false.");
        assert_eq!(ok(json!({"t": "abc"}))["t"], "abc");
        assert_eq!(err(json!({"t": "abcd"})), "T is too long.");
        assert_eq!(ok(json!({"t": "äöü"}))["t"], "äöü");
        assert_eq!(ok(json!({"t": 12}))["t"], "12");
        assert_eq!(ok(json!({"s": "a"}))["s"], "a");
        assert_eq!(
            err(json!({"s": true})),
            "Invalid option for S.",
            "str(True) is 'True', like Python"
        );
        assert_eq!(err(json!({"s": "z"})), "Invalid option for S.");
        assert_eq!(
            ok(json!({"d": "x".repeat(512)}))["d"]
                .as_str()
                .unwrap()
                .len(),
            512
        );
        assert_eq!(err(json!({"d": "x".repeat(513)})), "d is too long.");
        assert_eq!(
            ok(json!({"unknown": 1})).get("unknown"),
            None,
            "unknown keys are ignored"
        );
    }

    #[test]
    fn settings_payload_shapes() {
        let m = demo();
        assert_eq!(
            save(&m, &Map::new(), json!([])).unwrap_err().to_string(),
            "Add-on settings must be an object."
        );
        assert_eq!(
            save(&m, &Map::new(), json!("x")).unwrap_err().to_string(),
            "Add-on settings must be an object."
        );
        assert_eq!(
            save(&m, &Map::new(), json!({"settings": []}))
                .unwrap_err()
                .to_string(),
            "settings must be an object"
        );
        assert_eq!(
            save(&m, &Map::new(), json!({"host": "h"})).unwrap().config["host"],
            "h",
            "bare settings object"
        );
        let none = save(&m, &Map::new(), json!({})).unwrap();
        assert!(!none.changed);
        assert_eq!(none.config["port"], 1234);
        assert_eq!(
            validate_config(&m, &json!({"settings": {"host": "h"}})).unwrap()["host"],
            "h"
        );
        assert!(validate_config(&m, &json!({"settings": {"port": 0}})).is_err());
        // a failed save changes nothing even if earlier keys were fine
        assert!(save(
            &m,
            &Map::new(),
            json!({"settings": {"host": "h", "port": 0}})
        )
        .is_err());
    }

    #[test]
    fn unchanged_values_are_not_reported_as_changed() {
        let m = demo();
        let first = save(&m, &Map::new(), json!({"port": 1000})).unwrap();
        assert!(first.changed);
        assert!(
            !save(&m, &first.config, json!({"port": 1000.0}))
                .unwrap()
                .changed
        );
        assert!(
            !save(&m, &first.config, json!({"port": "1000"}))
                .unwrap()
                .changed
        );
        assert!(
            save(&m, &first.config, json!({"port": 1001}))
                .unwrap()
                .changed
        );
    }

    #[test]
    fn valid_rows_are_stored_with_defaults() {
        let m = list_manifest();
        let out = save(&m, &Map::new(), json!({"settings": {"rows": [{"title": "hi", "at": "07:30", "day": "2026-12-25", "n": "4"}]}})).unwrap();
        assert_eq!(
            out.config["rows"],
            json!([{"title": "hi", "at": "07:30", "day": "2026-12-25", "n": 4, "kind": "a", "on": true}])
        );
    }

    #[test]
    fn invalid_rows_are_refused() {
        let m = list_manifest();
        let too_many: Vec<Value> = vec![json!({"title": "a"}); 4];
        let cases = [
            json!("nope"),
            json!([1]),
            json!([{"title": "toolong"}]),
            json!([{"at": "7:30"}]),
            json!([{"day": "25.12.2026"}]),
            json!([{"n": 12}]),
            json!([{"kind": "z"}]),
            json!(too_many),
            json!(5),
            json!([{"on": "maybe"}]),
            json!([{"at": "24:00"}]),
        ];
        for rows in cases {
            assert!(
                save(&m, &Map::new(), json!({"settings": {"rows": rows.clone()}})).is_err(),
                "{rows}"
            );
        }
        let e = |rows: Value| {
            save(&m, &Map::new(), json!({"settings": {"rows": rows}}))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(e(json!([1])), "Row 1 must be an object.");
        assert_eq!(
            e(json!([{}, {"title": "toolong"}])),
            "Title (row 2) is too long."
        );
        assert_eq!(
            e(json!([{"at": "7:30"}])),
            "At (row 1) must look like 14:30."
        );
        assert_eq!(
            e(json!([{"day": "x"}])),
            "Day (row 1) must be a date like 2026-12-31."
        );
        assert_eq!(e(json!([{"n": 12}])), "N (row 1) must be between 0 and 9.");
        assert_eq!(
            e(json!(vec![json!({}); 4])),
            "Rows may have at most 3 rows."
        );
        assert_eq!(e(json!("not json")), "Rows must contain a valid list.");
        assert_eq!(e(json!("{}")), "Rows must be a list.");
        assert_eq!(e(json!(7)), "Rows must be a list.");
    }

    #[test]
    fn rows_from_text_and_blank_cells() {
        let m = list_manifest();
        let out = save(
            &m,
            &Map::new(),
            json!({"rows": "[{\"title\": \"x\", \"n\": \"\", \"at\": \" 08:00 \"}]"}),
        )
        .unwrap();
        assert_eq!(
            out.config["rows"],
            json!([{"title": "x", "at": "08:00", "day": "", "n": 0, "kind": "a", "on": true}])
        );
        assert_eq!(
            save(&m, &Map::new(), json!({"rows": ""})).unwrap().config["rows"],
            json!([])
        );
        let out = save(&m, &Map::new(), json!({"rows": [{"on": "off", "n": 3.0}]})).unwrap();
        assert_eq!(out.config["rows"][0]["on"], false);
        assert_eq!(out.config["rows"][0]["n"], 3);
        let big = Manifest::parse(&json!({"settings": [{"key": "r", "type": "list", "max_rows": 200, "columns": [{"key": "t", "max_length": 2048}]}]})).unwrap();
        let rows: Vec<Value> = (0..200).map(|_| json!({"t": "x".repeat(400)})).collect();
        assert_eq!(
            save(&big, &Map::new(), json!({"r": rows}))
                .unwrap_err()
                .to_string(),
            "r is too large."
        );
    }

    #[test]
    fn bad_declared_limits_are_errors_not_panics() {
        let m = Manifest::parse(&json!({"settings": [
            {"key": "t", "type": "text", "max_length": "abc"},
            {"key": "n", "type": "number", "step": "x"},
            {"key": "l", "type": "list", "columns": [{"key": "c", "type": "number", "min": "zzz"}]},
        ]}))
        .unwrap();
        assert!(save(&m, &Map::new(), json!({"t": "x"})).is_err());
        assert!(save(&m, &Map::new(), json!({"n": 1})).is_err());
        assert!(save(&m, &Map::new(), json!({"l": [{"c": 1}]})).is_err());
        let lengths = Manifest::parse(&json!({"settings": [{"key": "t", "type": "text", "max_length": -5}, {"key": "u", "type": "text", "max_length": 99999}]})).unwrap();
        assert!(
            save(&lengths, &Map::new(), json!({"t": "ab"})).is_err(),
            "limit is clamped to at least 1"
        );
        assert!(save(
            &lengths,
            &Map::new(),
            json!({"t": "a", "u": "x".repeat(2048)})
        )
        .is_ok());
        assert!(save(&lengths, &Map::new(), json!({"u": "x".repeat(2049)})).is_err());
    }

    #[test]
    fn unicode_everywhere() {
        let m = Manifest::parse(&json!({"name": "日本語 アドオン", "settings": [{"key": "greeting", "label": "挨拶", "type": "text", "default": "こんにちは"}], "actions": [{"id": "go", "label": "実行", "args": ["--名前"]}]})).unwrap();
        assert_eq!(m.settings[0].label, "挨拶");
        let out = save(&m, &Map::new(), json!({"greeting": "🎉"})).unwrap();
        assert_eq!(out.config["greeting"], "🎉");
        assert_eq!(m.actions[0].args, ["--名前"]);
    }
}
