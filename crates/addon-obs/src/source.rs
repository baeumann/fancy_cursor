//! "Add / update full Rubber Ring overlay": the transparent Browser Source in the active OBS scene.

use serde_json::{json, Value};

use crate::events::Settings;
use crate::obs::{Client, Error};

const SOURCE: &str = "Rubber Ring Cursor";

pub fn add_browser_source(settings: &Settings, api_url: &str) -> Result<String, Error> {
    let mut obs = Client::connect(&settings.host, settings.port, &settings.password, 0)?;
    let scene = obs.request("GetCurrentProgramScene", json!({}))?;
    let scene = scene["currentProgramSceneName"]
        .as_str()
        .or_else(|| scene["sceneName"].as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::Request("OBS did not report an active program scene.".into()))?
        .to_string();
    let video = obs
        .request("GetVideoSettings", json!({}))
        .unwrap_or(Value::Null);
    let width = video["baseWidth"].as_u64().unwrap_or(1920).max(1);
    let height = video["baseHeight"].as_u64().unwrap_or(1080).max(1);
    let input_settings = json!({
        // The query changes when the page does, so OBS does not show a cached one.
        "url": format!("{}/obs/?rr=full-alpha-v5", api_url.trim_end_matches('/')),
        "width": width,
        "height": height,
        "fps_custom": true,
        "fps": 60,
        "shutdown": true,
        "restart_when_active": true,
        "is_local_file": false,
    });
    let inputs = obs.request("GetInputList", json!({}))?;
    let existing = inputs["inputs"]
        .as_array()
        .and_then(|list| list.iter().find(|i| i["inputName"] == SOURCE))
        .map(|i| i["inputKind"].as_str().unwrap_or("").to_string());
    match existing {
        Some(kind) if !kind.starts_with("browser_source") => {
            return Err(Error::Request(format!(
                "OBS already has an input named '{SOURCE}' that is not a Browser Source. Rename it and try again."
            )));
        }
        Some(_) => {
            obs.request(
                "SetInputSettings",
                json!({"inputName": SOURCE, "inputSettings": input_settings, "overlay": true}),
            )?;
            // Reload the page even if the address stayed the same (not supported by every OBS version).
            let _ = obs.request(
                "PressInputPropertiesButton",
                json!({"inputName": SOURCE, "propertyName": "refreshnocache"}),
            );
        }
        None => {
            obs.request(
                "CreateInput",
                json!({"sceneName": scene, "inputName": SOURCE, "inputKind": "browser_source",
                       "inputSettings": input_settings, "sceneItemEnabled": true}),
            )?;
        }
    }
    let item_of = |items: &Value| {
        items["sceneItems"]
            .as_array()
            .and_then(|list| list.iter().find(|i| i["sourceName"] == SOURCE))
            .and_then(|i| i["sceneItemId"].as_u64())
    };
    let mut items = obs.request("GetSceneItemList", json!({"sceneName": scene}))?;
    let item = match item_of(&items) {
        Some(item) => item,
        None => {
            let created = obs.request(
                "CreateSceneItem",
                json!({"sceneName": scene, "sourceName": SOURCE, "sceneItemEnabled": true}),
            )?;
            items = obs.request("GetSceneItemList", json!({"sceneName": scene}))?;
            created["sceneItemId"]
                .as_u64()
                .or_else(|| item_of(&items))
                .ok_or_else(|| Error::Request("OBS did not return the new scene item.".into()))?
        }
    };
    obs.request(
        "SetSceneItemEnabled",
        json!({"sceneName": scene, "sceneItemId": item, "sceneItemEnabled": true}),
    )?;
    // The highest index is the top of the source list, above the game or desktop capture.
    let top = items["sceneItems"]
        .as_array()
        .map_or(0, |l| l.len().saturating_sub(1));
    obs.request(
        "SetSceneItemIndex",
        json!({"sceneName": scene, "sceneItemId": item, "sceneItemIndex": top}),
    )?;
    obs.close();
    Ok(format!(
        "Added or updated '{SOURCE}' in OBS scene '{scene}' ({width}×{height}). All Rubber Ring layers are drawn \
         with per-pixel alpha; no colour key or window capture is needed."
    ))
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use tungstenite::Message;

    use super::*;
    use crate::obs::authentication;

    /// A pretend OBS with a password, an empty scene and one other source.
    fn fake_obs(listener: TcpListener) -> Vec<String> {
        let (stream, _) = listener.accept().unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        let send = |socket: &mut tungstenite::WebSocket<std::net::TcpStream>, value: Value| {
            socket.send(Message::text(value.to_string())).unwrap();
        };
        send(
            &mut socket,
            json!({"op": 0, "d": {"rpcVersion": 1, "authentication": {"salt": "s", "challenge": "c"}}}),
        );
        let mut requests = Vec::new();
        let mut created = false;
        while let Ok(message) = socket.read() {
            let Message::Text(text) = message else {
                continue;
            };
            let value: Value = serde_json::from_str(text.as_str()).unwrap();
            if value["op"] == 1 {
                assert_eq!(
                    value["d"]["authentication"],
                    authentication("pw", "s", "c").as_str()
                );
                send(
                    &mut socket,
                    json!({"op": 2, "d": {"negotiatedRpcVersion": 1}}),
                );
                continue;
            }
            let kind = value["d"]["requestType"].as_str().unwrap().to_string();
            let data = match kind.as_str() {
                "GetCurrentProgramScene" => json!({"currentProgramSceneName": "Game"}),
                "GetVideoSettings" => json!({"baseWidth": 2560, "baseHeight": 1440}),
                "GetInputList" => json!({"inputs": []}),
                "CreateInput" => {
                    created = true;
                    assert_eq!(value["d"]["requestData"]["inputSettings"]["width"], 2560);
                    json!({})
                }
                "GetSceneItemList" if created => json!({"sceneItems": [
                    {"sourceName": "Display", "sceneItemId": 1}, {"sourceName": SOURCE, "sceneItemId": 2}]}),
                "SetSceneItemIndex" => {
                    assert_eq!(value["d"]["requestData"]["sceneItemIndex"], 1);
                    json!({})
                }
                _ => json!({}),
            };
            send(
                &mut socket,
                json!({"op": 7, "d": {"requestId": value["d"]["requestId"], "requestStatus": {"result": true, "code": 100},
                       "responseData": data}}),
            );
            requests.push(kind);
        }
        requests
    }

    #[test]
    fn the_browser_source_is_created_on_top() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || fake_obs(listener));
        let settings = Settings::from(&json!({"port": port, "password": "pw"}));
        let message = add_browser_source(&settings, "http://127.0.0.1:8765").unwrap();
        assert!(message.contains("2560×1440"), "{message}");
        let requests = server.join().unwrap();
        assert!(requests.contains(&"CreateInput".to_string()));
        assert_eq!(requests.last().unwrap(), "SetSceneItemIndex");
    }

    #[test]
    fn a_missing_password_is_reported_as_such() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || fake_obs(listener));
        let settings = Settings::from(&json!({"port": port}));
        let error = add_browser_source(&settings, "http://127.0.0.1:8765").unwrap_err();
        assert!(matches!(error, Error::Password(_)), "{error}");
        server.join().unwrap();
    }
}
