//! The `overlay_layers` payload of the Python `_publish_obs_cursor`, read by `obs/browser_source/overlay-script.js`.

use crate::Engine;
use rr_core::consts::{OUTLINE_COLOR, OUTLINE_OFFSETS};
use serde_json::{json, Map, Value};

fn r3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

impl Engine {
    /// The `overlay_layers` object: ring, horizontal, pixel_map, visualizer, chat, toast, particles (positions are
    /// relative to the cursor, in physical pixels, like the Python publication).
    pub fn obs_layers(&self) -> Value {
        let (cx, cy) = self.cursor;
        let offsets: Vec<Value> = OUTLINE_OFFSETS
            .iter()
            .map(|&(x, y)| json!([x * self.ui, y * self.ui]))
            .collect();

        let ring_nodes: Vec<Value> = self
            .nodes
            .iter()
            .map(|n| json!({"x": r3(n.rx - cx), "y": r3(n.ry - cy)}))
            .collect();
        let h_nodes: Vec<Value> = self
            .hnodes
            .iter()
            .map(|n| json!({"x": r3(n.rx - cx), "y": r3(n.ry - cy), "character": n.ch.to_string()}))
            .collect();
        let p_nodes: Vec<Value> = self
            .pnodes
            .iter()
            .map(|n| json!({"x": r3(n.rx - cx), "y": r3(n.ry - cy), "color": n.color}))
            .collect();

        let mut horizontal = to_map(serde_json::to_value(&self.horizontal));
        horizontal.insert("outline_offsets".into(), Value::Array(offsets.clone()));
        horizontal.insert("nodes".into(), Value::Array(h_nodes));
        let mut pixel_map = to_map(serde_json::to_value(&self.pixel));
        pixel_map.insert("nodes".into(), Value::Array(p_nodes));

        let cells: Vec<Value> = self
            .viz
            .cells
            .iter()
            .map(|c| {
                json!({
                    "x": r3(c.x - cx), "y": r3(c.y - cy), "w": r3(c.w), "h": r3(c.h),
                    "color": format!("#{:02X}{:02X}{:02X}", c.rgb[0], c.rgb[1], c.rgb[2]),
                    "alpha": r3(f64::from(c.alpha)), "solid": c.solid,
                })
            })
            .collect();
        let mut viz = to_map(serde_json::to_value(&self.viz.state));
        viz.insert("levels".into(), json!(self.viz.levels));
        viz.insert("visible".into(), json!(self.viz.visible));
        viz.insert("cells".into(), Value::Array(cells));
        viz.insert("beats".into(), json!(self.viz.beats));

        let bubbles: Vec<Value> = self
            .bubbles
            .iter()
            .map(|b| {
                json!({
                    "x": r3(b.rx - cx),
                    "y": r3(b.ry - cy),
                    "width": b.w,
                    "height": b.h,
                    "username": b.username,
                    "message": b.message,
                    "color": b.color,
                    "badges": b.badges.iter().take(4).collect::<Vec<_>>(),
                })
            })
            .collect();

        let toast = match &self.toast {
            Some(t) => serde_json::to_value(&t.toast).unwrap_or(Value::Null),
            None => Value::Null,
        };

        json!({
            "ui_scale": self.ui,
            "ring": {
                "visible": self.visible && !self.current_text.is_empty(),
                "text": self.current_text,
                "color": self.current_color,
                "outline": OUTLINE_COLOR,
                "outline_offsets": offsets,
                "font_size": 12.0 * self.ui,
                "nodes": ring_nodes,
            },
            "horizontal": horizontal,
            "pixel_map": pixel_map,
            "visualizer": viz,
            "chat": {"bubbles": bubbles},
            "toast": toast,
            "particles": [],
        })
    }
}

fn to_map(v: Result<Value, serde_json::Error>) -> Map<String, Value> {
    match v {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}
