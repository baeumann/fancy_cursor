import time
import unittest
from rubber_ring.events import EventManager


def event(source, name, priority="normal", layers=None, duration=5):
    return {"source_id": source, "event": name, "priority": priority,
            "layers": layers or {"ring": True}, "duration": duration, "text": name}


class EventManagerTests(unittest.TestCase):
    def test_conflicting_notifications_queue(self):
        manager = EventManager()
        first = manager.submit(event("reminders", "reminder"))
        second = manager.submit(event("twitch", "raid"))
        self.assertEqual(first["status"], "active")
        self.assertEqual(second["status"], "queued")
        self.assertEqual(manager.snapshot()["active"][0]["source_id"], "reminders")

    def test_critical_event_preempts_lower_priority_owner(self):
        manager = EventManager()
        manager.submit(event("reminders", "reminder", "low"))
        payload = event("twitch", "raid", "critical")
        payload["color"] = "#a855f7"
        result = manager.submit(payload)
        self.assertEqual(result["status"], "active")
        active = manager.snapshot()["active"][0]
        self.assertEqual(active["source_id"], "twitch")
        self.assertEqual(active["color"], "#a855f7")

    def test_independent_layers_can_run_at_once(self):
        manager = EventManager()
        manager.submit(event("one", "ring", layers={"ring": True}))
        result = manager.submit(event("two", "toast", layers={"toast": True}))
        self.assertEqual(result["status"], "active")
        self.assertEqual(len(manager.snapshot()["active"]), 2)

    def test_source_clear_does_not_clear_other_sources(self):
        manager = EventManager()
        manager.submit(event("one", "one", layers={"ring": True}))
        manager.submit(event("two", "two", layers={"toast": True}))
        cleared = manager.clear_source("one")
        self.assertEqual(cleared["active_cleared"], 1)
        active = manager.snapshot()["active"]
        self.assertEqual([x["source_id"] for x in active], ["two"])

    def test_expired_queued_events_are_not_promoted(self):
        manager = EventManager()
        manager.submit(event("one", "owner", "normal", duration=1))
        manager.submit(event("two", "short", "normal", duration=0.1))
        time.sleep(0.15)
        # The short queued notification has expired, so the owner remains the only event.
        active = manager.snapshot()["active"]
        self.assertEqual([x["source_id"] for x in active], ["one"])


if __name__ == "__main__":
    unittest.main()
