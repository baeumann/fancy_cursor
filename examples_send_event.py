"""Example: send an add-on event to the Rubber Ring hub."""
from rubber_ring.client import RubberRingClient

rr = RubberRingClient()
result = rr.send_event(
    "twitch.raid",
    source_id="twitch-addon",
    priority="critical",
    layers={"ring": True, "horizontal": True, "pixel": True, "particles": True, "toast": True},
    duration=8,
    text="A Twitch raid just arrived!",
    sound="success",
)
print(result)
