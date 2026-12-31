//! What each event looks and sounds like (the same sprites, texts, colours and sounds as before).

use serde_json::{json, Value};

struct Sprite {
    rows: [&'static str; 8],
    palette: &'static [(&'static str, &'static str)],
}

const TWITCH: Sprite = Sprite {
    rows: [
        ".PPPPPP.", "PWWWWWWP", "PW.WW.WP", "PW.WW.WP", "PWWWWWWP", "PPWWPPPP", ".PWPP...",
        ".PP.....",
    ],
    palette: &[("P", "#9146FF"), ("W", "#FFFFFF")],
};
const STAR: Sprite = Sprite {
    rows: [
        "...YY...", "...YY...", ".YYYYYY.", "YYYYYYYY", ".YYYYYY.", "..YYYY..", ".YY..YY.",
        "YY....YY",
    ],
    palette: &[("Y", "#FFD700")],
};
const HEART: Sprite = Sprite {
    rows: [
        ".RR..RR.", "RRRRRRRR", "RRRRRRRR", "RRRRRRRR", ".RRRRRR.", "..RRRR..", "...RR...",
        "........",
    ],
    palette: &[("R", "#00CCFF")],
};
const GEM: Sprite = Sprite {
    rows: [
        "..MMMM..", ".MWWWWM.", "MWMMMMWM", "MMMMMMMM", ".MMMMMM.", "..MMMM..", "...MM...",
        "........",
    ],
    palette: &[("M", "#FF66FF"), ("W", "#FFFFFF")],
};
const ROCKET: Sprite = Sprite {
    rows: [
        "...RR...", "..RWWR..", "..RWWR..", ".RRRRRR.", "RRRRRRRR", "R.RRRR.R", "..O..O..",
        ".OO..OO.",
    ],
    palette: &[("R", "#FF4444"), ("W", "#FFFFFF"), ("O", "#FFAA00")],
};
const COIN: Sprite = Sprite {
    rows: [
        "..GGGG..", ".GYYYYG.", "GYGYYGYG", "GYGYYGYG", "GYGYYGYG", "GYGYYGYG", ".GYYYYG.",
        "..GGGG..",
    ],
    palette: &[("G", "#00FFAA"), ("Y", "#FFD700")],
};

/// One alert, ready to be sent to `POST /overlay`.
pub struct Alert {
    pub ring: String,
    pub horizontal: String,
    color: &'static str,
    sprite: &'static Sprite,
    sound: Value,
}

const MAX_TEXT: usize = 200;

impl Alert {
    /// The base owns the timeout, so a late callback cannot clear a newer alert.
    pub fn payload(&self, duration: f64, sounds: bool) -> Value {
        let cut = |text: &str| text.chars().take(MAX_TEXT).collect::<String>();
        let palette: serde_json::Map<String, Value> = self
            .sprite
            .palette
            .iter()
            .map(|(k, v)| ((*k).to_string(), json!(v)))
            .collect();
        let mut payload = json!({
            "ring": {"text": cut(&self.ring), "color": self.color, "visible": true},
            "horizontal": {"text": cut(&self.horizontal), "color": "#FFFFFF", "visible": true, "offset_x": 0, "offset_y": 68},
            "pixel_map": {"rows": self.sprite.rows, "palette": palette, "pixel_size": 5, "visible": true,
                          "offset_x": 64, "offset_y": -20, "wobble": true},
            "duration": duration,
        });
        if sounds {
            payload["sound"] = self.sound.clone();
        }
        payload
    }
}

fn alert(
    ring: &str,
    horizontal: String,
    color: &'static str,
    sprite: &'static Sprite,
    sound: Value,
) -> Alert {
    Alert {
        ring: ring.into(),
        horizontal,
        color,
        sprite,
        sound,
    }
}

pub fn connected() -> Alert {
    alert(
        "TWITCH CONNECTED • ",
        "EVENTSUB ACTIVE".into(),
        "#9146FF",
        &TWITCH,
        json!({"preset": "success"}),
    )
}

pub fn test() -> Alert {
    alert(
        "TWITCH TEST • ",
        "YOUR ALERTS ARE WORKING".into(),
        "#9146FF",
        &TWITCH,
        json!({"preset": "success"}),
    )
}

/// The alert for an EventSub notification.
pub fn for_event(kind: &str, event: &Value) -> Option<Alert> {
    let name = |key: &str| {
        event[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Anonymous")
            .to_string()
    };
    let user = name("user_name");
    Some(match kind {
        "channel.follow" => alert(
            "NEW FOLLOWER • ",
            format!("WELCOME {user}!"),
            "#00CCFF",
            &HEART,
            json!({"matrix": "346", "step_ms": 150, "volume": 0.18}),
        ),
        "channel.subscribe" => alert(
            "NEW SUBSCRIBER ★ ",
            format!("THANK YOU {user}!"),
            "#FFD700",
            &STAR,
            json!({"matrix": "13568", "step_ms": 130, "volume": 0.22}),
        ),
        "channel.cheer" => {
            let bits = event["bits"].as_u64().unwrap_or(0);
            alert(
                "BITS CHEER • ",
                format!("{user} · {bits} BITS"),
                "#FF66FF",
                &GEM,
                json!({"matrix": "46868", "step_ms": 110, "volume": 0.2}),
            )
        }
        "channel.raid" => {
            let raider = name("from_broadcaster_user_name");
            let viewers = event["viewers"].as_u64().unwrap_or(0);
            alert(
                "INCOMING RAID • ",
                format!("{raider} ({viewers})"),
                "#FF4444",
                &ROCKET,
                json!({"matrix": "1155668", "step_ms": 120, "volume": 0.25}),
            )
        }
        "channel.channel_points_custom_reward_redemption.add" => {
            let reward = event["reward"]["title"].as_str().unwrap_or("a reward");
            alert(
                "REWARD REDEEMED • ",
                format!("{user}: {reward}"),
                "#00FFAA",
                &COIN,
                json!({"preset": "chime"}),
            )
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_subscribed_event_has_an_alert() {
        let event = json!({"user_name": "Ada", "bits": 100, "viewers": 7, "from_broadcaster_user_name": "Bo",
                           "reward": {"title": "Hydrate"}});
        for kind in [
            "channel.follow",
            "channel.subscribe",
            "channel.cheer",
            "channel.raid",
            "channel.channel_points_custom_reward_redemption.add",
        ] {
            let payload = for_event(kind, &event).unwrap().payload(6.0, true);
            assert!(payload["sound"].is_object(), "{kind}");
            assert_eq!(payload["pixel_map"]["rows"].as_array().unwrap().len(), 8);
        }
        assert_eq!(
            for_event("channel.raid", &event).unwrap().horizontal,
            "Bo (7)"
        );
        assert!(for_event("channel.cheer", &json!({"bits": 1}))
            .unwrap()
            .horizontal
            .starts_with("Anonymous"));
        assert!(for_event("stream.online", &event).is_none());
    }
}
