//! Which reminders are due, and the files that remember it (same formats as the earlier Python add-on).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rr_sdk::LocalTime;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};

/// The saved settings, with every number clamped to its range.
pub struct Settings {
    /// The whole settings object as stored (so that writing it back loses nothing).
    pub raw: Map<String, Value>,
    pub reminders: Vec<Value>,
    pub poll_interval: f64,
    pub catch_up_minutes: i64,
    pub snooze_minutes: i64,
}

fn number(value: Option<&Value>, default: f64, low: f64, high: f64) -> f64 {
    let parsed = match value {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    };
    parsed
        .filter(|n: &f64| n.is_finite())
        .unwrap_or(default)
        .clamp(low, high)
}

impl Settings {
    pub fn load(path: &Path) -> Settings {
        let raw = match read_json(path) {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        Settings {
            reminders: raw
                .get("reminders")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            poll_interval: number(raw.get("poll_interval"), 1.0, 0.25, 10.0),
            catch_up_minutes: number(raw.get("catch_up_minutes"), 10.0, 0.0, 120.0) as i64,
            snooze_minutes: number(raw.get("snooze_minutes"), 10.0, 1.0, 240.0) as i64,
            raw,
        }
    }
}

fn text(row: &Value, key: &str, default: &str) -> String {
    match row.get(key) {
        None => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => "None".into(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.into(),
        Some(other) => other.to_string(),
    }
}

pub fn sound_of(row: &Value) -> String {
    text(row, "sound", "soothing")
}

fn enabled(row: &Value) -> bool {
    match row.get("enabled") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(Value::Null) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(_) => true,
    }
}

/// A stable identity for a row, so the table needs no hidden id column.
pub fn reminder_key(row: &Value) -> String {
    let joined = ["title", "time", "repeat", "date"]
        .map(|key| text(row, key, ""))
        .join("|");
    let digest = Sha1::digest(joined.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// What has fired (owned by the running scheduler).
#[derive(Debug, Default, PartialEq, Clone)]
pub struct State {
    pub fired: Map<String, Value>,
    pub seen: Map<String, Value>,
    pub last: Value,
}

impl State {
    fn from_value(value: Option<Value>) -> State {
        let value = value.unwrap_or(Value::Null);
        let map = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        };
        State {
            fired: map("fired"),
            seen: map("seen"),
            last: value.get("last").cloned().unwrap_or(Value::Null),
        }
    }

    fn to_value(&self) -> Value {
        json!({"fired": self.fired, "seen": self.seen, "last": self.last})
    }
}

fn scheduled_today(row: &Value, now: LocalTime) -> Option<LocalTime> {
    let time = text(row, "time", "");
    let (hour, minute) = time.split_once(':')?;
    now.at(hour.trim().parse().ok()?, minute.trim().parse().ok()?)
}

/// Reminders to show now; `state` is updated.
///
/// A reminder is shown in its own minute and, if the PC was asleep or busy then, up to `catch_up` minutes later.
/// It is shown once per day, and never late for a reminder that was created after its time.
pub fn due_reminders(
    rows: &[Value],
    now: LocalTime,
    state: &mut State,
    catch_up: i64,
) -> Vec<Value> {
    let mut due = Vec::new();
    let mut alive = Vec::new();
    for row in rows {
        if !row.is_object() || !enabled(row) || text(row, "title", "").trim().is_empty() {
            continue;
        }
        let key = reminder_key(row);
        alive.push(key.clone());
        let first_seen = state
            .seen
            .entry(key.clone())
            .or_insert_with(|| json!(now.to_string()))
            .as_str()
            .and_then(LocalTime::parse)
            .unwrap_or(now);
        let Some(scheduled) = scheduled_today(row, now) else {
            continue;
        };
        let applies = match text(row, "repeat", "daily").as_str() {
            "daily" => true,
            "weekdays" => now.weekday() < 5,
            "once" => text(row, "date", "") == now.date(),
            _ => false,
        };
        let stamp = format!("{} {}", scheduled.date(), scheduled.hhmm());
        if !applies || state.fired.get(&key).and_then(Value::as_str) == Some(stamp.as_str()) {
            continue;
        }
        if now < scheduled || now >= scheduled.plus_minutes(1 + catch_up.max(0)) {
            continue;
        }
        if first_seen > scheduled.plus_minutes(1) {
            continue; // created after its time: that was meant for another day
        }
        state.fired.insert(key, json!(stamp));
        due.push(row.clone());
    }
    // Forget reminders that no longer exist.
    state.fired.retain(|key, _| alive.contains(key));
    state.seen.retain(|key, _| alive.contains(key));
    due
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let temporary = path.with_file_name(name);
    fs::write(&temporary, serde_json::to_string_pretty(value)?)?;
    fs::rename(temporary, path)
}

/// The settings file and the two files next to it.
pub struct Files {
    config: PathBuf,
}

impl Files {
    pub fn new(config: PathBuf) -> Files {
        Files { config }
    }

    pub fn config(&self) -> &Path {
        &self.config
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let stem = self
            .config
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        self.config.with_file_name(format!("{stem}{suffix}"))
    }

    fn state_path(&self) -> PathBuf {
        self.sibling(".state.json")
    }

    /// Requests from the Snooze button (a short-lived process).
    fn snooze_path(&self) -> PathBuf {
        self.sibling(".snooze.json")
    }

    fn snoozes(&self) -> Vec<Value> {
        match read_json(&self.snooze_path()) {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        }
    }

    /// Snoozed reminders whose time has come (they are removed from the file).
    fn take_due_snoozes(&self, now: LocalTime) -> Vec<Value> {
        let items = self.snoozes();
        let total = items.len();
        let (mut due, mut waiting) = (Vec::new(), Vec::new());
        for item in items {
            match item
                .get("due")
                .and_then(Value::as_str)
                .and_then(LocalTime::parse)
            {
                Some(when) if when <= now => due.push(item),
                Some(_) => waiting.push(item),
                None => {}
            }
        }
        if !due.is_empty() || waiting.len() != total {
            let _ = write_json(&self.snooze_path(), &Value::Array(waiting));
        }
        due
    }

    /// The Snooze button: show the reminder that fired last once more after the snooze time.
    pub fn snooze_last(&self, now: LocalTime) -> Result<String, String> {
        let state = State::from_value(read_json(&self.state_path()));
        let title = text(&state.last, "title", "");
        if title.is_empty() {
            return Err("No reminder has been shown yet, so there is nothing to snooze.".into());
        }
        let minutes = Settings::load(&self.config).snooze_minutes;
        let due = now.plus_minutes(minutes);
        let mut items = self.snoozes();
        items.push(json!({"title": title, "sound": sound_of(&state.last), "due": due.to_string()}));
        let keep = items.len().saturating_sub(20);
        write_json(&self.snooze_path(), &Value::Array(items.split_off(keep)))
            .map_err(|e| format!("Cannot save the snooze: {e}"))?;
        Ok(format!(
            "Snoozed '{title}' for {minutes} minutes (until {}).",
            due.hhmm()
        ))
    }

    /// A one-time reminder that has fired is switched off in the saved settings.
    fn switch_off_finished(&self, shown: &[Value]) {
        let done: Vec<String> = shown
            .iter()
            .filter(|row| text(row, "repeat", "") == "once")
            .map(reminder_key)
            .collect();
        if done.is_empty() {
            return;
        }
        let mut settings = Settings::load(&self.config);
        let mut changed = false;
        for row in &mut settings.reminders {
            if row.is_object() && enabled(row) && done.contains(&reminder_key(row)) {
                row["enabled"] = json!(false);
                changed = true;
            }
        }
        if changed {
            settings
                .raw
                .insert("reminders".into(), Value::Array(settings.reminders));
            let _ = write_json(&self.config, &Value::Object(settings.raw));
        }
    }

    /// Older versions kept reminders inside the base app (`alerts.json`).  Takes them over once.
    pub fn import_legacy(&self, legacy: &Path) -> usize {
        let Some(Value::Array(items)) = read_json(legacy) else {
            return 0;
        };
        let mut settings = Settings::load(&self.config);
        if !settings.reminders.is_empty() {
            return 0;
        }
        let rows: Vec<Value> = items
            .iter()
            .filter(|item| item.is_object() && !text(item, "title", "").trim().is_empty())
            .map(|item| {
                let repeat = text(item, "repeat", "daily");
                let repeat = if ["daily", "weekdays", "once"].contains(&repeat.as_str()) {
                    repeat
                } else {
                    "daily".into()
                };
                let completed = item
                    .get("completed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                json!({
                    "title": text(item, "title", "").chars().take(80).collect::<String>(),
                    "time": text(item, "time", "12:00"),
                    "repeat": repeat,
                    "date": item.get("date").and_then(Value::as_str).unwrap_or(""),
                    "sound": sound_of(item),
                    "enabled": enabled(item) && !completed,
                })
            })
            .collect();
        let count = rows.len();
        if count > 0 {
            settings.raw.insert("reminders".into(), Value::Array(rows));
            if write_json(&self.config, &Value::Object(settings.raw)).is_err() {
                return 0;
            }
        }
        let _ = fs::rename(legacy, legacy.with_extension("json.imported"));
        count
    }
}

/// A card to show.
pub struct Card {
    pub title: String,
    pub label: &'static str,
    pub time: String,
    pub sound: String,
}

/// The running scheduler.
pub struct Scheduler {
    files: Files,
    state: State,
    written: State,
}

fn is_hhmm(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 5 && b[2] == b':' && [0, 1, 3, 4].iter().all(|&i| b[i].is_ascii_digit())
}

impl Scheduler {
    pub fn new(files: Files) -> Scheduler {
        let state = State::from_value(read_json(&files.state_path()));
        Scheduler {
            written: state.clone(),
            state,
            files,
        }
    }

    /// One check.  `show` returns `false` when Rubber Ring did not answer; that reminder is tried again later.
    pub fn tick(&mut self, now: LocalTime, show: &mut dyn FnMut(&Card) -> bool) -> Settings {
        let settings = Settings::load(self.files.config());
        let mut shown = Vec::new();
        for row in due_reminders(
            &settings.reminders,
            now,
            &mut self.state,
            settings.catch_up_minutes,
        ) {
            let time = text(&row, "time", "");
            let card = Card {
                title: text(&row, "title", ""),
                label: "REMINDER",
                time: if is_hhmm(&time) {
                    time.clone()
                } else {
                    now.hhmm()
                },
                sound: sound_of(&row),
            };
            if show(&card) {
                self.state.last = json!({"title": card.title, "sound": card.sound, "time": time});
                shown.push(row);
            } else {
                self.state.fired.remove(&reminder_key(&row));
            }
        }
        for item in self.files.take_due_snoozes(now) {
            let card = Card {
                title: text(&item, "title", ""),
                label: "SNOOZED REMINDER",
                time: now.hhmm(),
                sound: sound_of(&item),
            };
            if show(&card) {
                self.state.last = json!({"title": card.title, "sound": card.sound, "time": ""});
            } else {
                let mut items = self.files.snoozes();
                items.push(item);
                let _ = write_json(&self.files.snooze_path(), &Value::Array(items));
            }
        }
        self.files.switch_off_finished(&shown);
        if self.state != self.written
            && write_json(&self.files.state_path(), &self.state.to_value()).is_ok()
        {
            self.written = self.state.clone();
        }
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> LocalTime {
        LocalTime::parse(text).unwrap()
    }

    fn row(time: &str, repeat: &str) -> Value {
        json!({"title": "Lunch", "time": time, "repeat": repeat, "enabled": true})
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rr-sched-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fires_once_and_catches_up() {
        let rows = [row("12:00", "daily")];
        let mut state = State::default();
        assert!(due_reminders(&rows, at("2026-12-30T11:59:00"), &mut state, 10).is_empty());
        assert_eq!(
            due_reminders(&rows, at("2026-12-30T12:07:00"), &mut state, 10).len(),
            1
        );
        assert!(due_reminders(&rows, at("2026-12-30T12:08:00"), &mut state, 10).is_empty());
        assert!(
            due_reminders(&rows, at("2026-12-31T12:11:00"), &mut state, 10).is_empty(),
            "too late"
        );
        assert_eq!(
            due_reminders(&rows, at("2027-01-01T12:00:30"), &mut state, 0).len(),
            1
        );
    }

    #[test]
    fn created_after_its_time_is_not_shown_late() {
        let mut state = State::default();
        assert!(due_reminders(
            &[row("12:00", "daily")],
            at("2026-12-30T12:05:00"),
            &mut state,
            30
        )
        .is_empty());
    }

    #[test]
    fn weekdays_skip_the_weekend() {
        let mut state = State::default();
        let rows = [row("09:00", "weekdays")];
        assert!(due_reminders(&rows, at("2027-01-02T09:00:00"), &mut state, 0).is_empty()); // Saturday
        assert_eq!(
            due_reminders(&rows, at("2027-01-04T09:00:00"), &mut state, 0).len(),
            1
        );
    }

    #[test]
    fn key_matches_the_python_add_on() {
        // hashlib.sha1(b"Lunch|12:00|daily|").hexdigest()[:16]
        assert_eq!(reminder_key(&row("12:00", "daily")), "2c29b316d62dc1af");
    }

    #[test]
    fn once_switches_off_and_can_be_snoozed() {
        let dir = folder("once");
        let config = dir.join("scheduler.json");
        let rows = json!([{"title": "Call", "time": "08:00", "repeat": "once", "date": "2026-12-30", "sound": "chime"}]);
        write_json(
            &config,
            &json!({"reminders": rows, "snooze_minutes": 5, "extra": 1}),
        )
        .unwrap();
        let mut scheduler = Scheduler::new(Files::new(config.clone()));
        let mut cards = Vec::new();
        scheduler.tick(at("2026-12-30T08:00:01"), &mut |c| {
            cards.push((c.title.clone(), c.label));
            true
        });
        assert_eq!(cards, [("Call".to_string(), "REMINDER")]);
        let saved = read_json(&config).unwrap();
        assert_eq!(saved["reminders"][0]["enabled"], false);
        assert_eq!(saved["extra"], 1);

        let files = Files::new(config);
        assert!(files
            .snooze_last(at("2026-12-30T08:01:00"))
            .unwrap()
            .contains("08:06"));
        cards.clear();
        scheduler.tick(at("2026-12-30T08:06:00"), &mut |c| {
            cards.push((c.title.clone(), c.label));
            true
        });
        assert_eq!(cards, [("Call".to_string(), "SNOOZED REMINDER")]);
    }

    #[test]
    fn a_failed_card_is_tried_again() {
        let dir = folder("retry");
        let config = dir.join("scheduler.json");
        write_json(&config, &json!({"reminders": [row("12:00", "daily")]})).unwrap();
        let mut scheduler = Scheduler::new(Files::new(config));
        scheduler.tick(at("2026-12-30T11:00:00"), &mut |_| true);
        let mut tries = 0;
        for minute in ["12:00", "12:01", "12:02"] {
            scheduler.tick(at(&format!("2026-12-30T{minute}:00")), &mut |_| {
                tries += 1;
                tries > 1
            });
        }
        assert_eq!(tries, 2);
    }

    #[test]
    fn imports_the_old_list_once() {
        let dir = folder("legacy");
        let legacy = dir.join("alerts.json");
        write_json(
            &legacy,
            &json!([{"title": "Old", "time": "07:00", "repeat": "nonsense"}]),
        )
        .unwrap();
        let files = Files::new(dir.join("scheduler.json"));
        assert_eq!(files.import_legacy(&legacy), 1);
        assert!(!legacy.exists());
        assert_eq!(
            Settings::load(files.config()).reminders[0]["repeat"],
            "daily"
        );
    }
}
