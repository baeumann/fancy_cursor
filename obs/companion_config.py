from pathlib import Path
DEFAULTS = {
    "host":"127.0.0.1", "port":4455, "password":"", "event_hub":"http://127.0.0.1:8766",
    "source_id":"obs-companion", "duration":5, "sounds":True, "mic_input":"",
    "event_styles": {
        "stream_started":{"priority":"high","duration":8,"color":"#9b59ff","sound":"success"},
        "stream_stopped":{"priority":"critical","duration":5,"color":"#777b8f","sound":"notification"},
        "recording_started":{"priority":"normal","duration":5,"color":"#ef4444","sound":"success"},
        "recording_stopped":{"priority":"high","duration":5,"color":"#22c55e","sound":"success"},
        "scene_changed":{"priority":"low","duration":3,"color":"#38bdf8","sound":None},
        "mic_muted":{"priority":"normal","duration":5,"color":"#ef4444","sound":"warning"},
        "mic_unmuted":{"priority":"high","duration":4,"color":"#22c55e","sound":"success"},
        "replay_saved":{"priority":"normal","duration":4,"color":"#f59e0b","sound":"success"},
        "stream_error":{"priority":"critical","duration":10,"color":"#ef4444","sound":"warning"}
    },
    "enabled":{"stream_started":True,"stream_stopped":True,"recording_started":True,
               "recording_stopped":True,"scene_changed":True,"mic_muted":True,
               "mic_unmuted":True,"replay_saved":True,"stream_error":True}
}
