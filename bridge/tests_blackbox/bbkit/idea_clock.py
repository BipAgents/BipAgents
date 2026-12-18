"""One private clock per compiled bridge. The tests advance the scheduler, never its counters."""
from datetime import datetime, timedelta
from zoneinfo import ZoneInfo


class IdeaClock:
    def __init__(self, bridge, hour):
        self.path = bridge.root / "idea-clock"
        bridge.env_extra["BB_CLOCK"] = str(self.path)
        self.now = datetime(2026, 12, 7, hour, 5, tzinfo=ZoneInfo("Europe/Paris"))
        self.advance(0)

    def advance(self, days=1, hour=None):
        self.now += timedelta(days=days)
        if hour is not None:
            self.now = self.now.replace(hour=hour)
        temp = self.path.with_suffix(".tmp")
        temp.write_text(str(self.now.timestamp()))
        temp.replace(self.path)

    def date(self, days=0):
        return self.now.date() + timedelta(days=days)

    def at(self, days, hour, minute=0):
        return datetime.combine(self.date(days), self.now.time(), self.now.tzinfo).replace(hour=hour, minute=minute)
