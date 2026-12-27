"""The answer runner's last look at the clock, on the sealed driver with a made-up clock and two made-up boxes.

A block needs 6,000 seconds before the end of its booking when it starts. Whatever happens between the
first look and the start (a slow query, a wait for quiet, a slow disk) counts against that time.
"""

from pathlib import Path

import fixtures  # first: it puts the kit's own folders on the import path
import pytest

answers = fixtures.answers

END = 1798358400 + 36000  # fixtures.Harness books 08:00Z to 18:00Z
ROOM = 6000


class Day:
    """One day that notes how much time each start has left; `slow` names the step that takes two seconds."""

    def __init__(self, tmp_path, monkeypatch, slow="", tag="D.1", left=ROOM):
        self.h = h = fixtures.Harness(tmp_path)
        self.starts, self.made, self.slow, self.tag = {}, False, slow, tag
        self.next = None
        backend, bookings, fresh, journal = h.backend, h.bookings, answers.fresh_dir, answers.History.append
        if tag == "D.1":
            h.time = END - left

        def step(name):
            if self.slow == name:
                self.slow = ""
                h.time += 2

        def query():
            text = bookings()
            if self.made and self.slow == "query":
                step("query")
            if self.made and self.slow == "successor":
                return text.replace("; counted run ", "; the next run, not ")
            return text

        def folder(path):
            fresh(path)
            if Path(path).parent == h.day and self.next == self.tag:
                self.made = True
                step("folder")

        def append(history, kind, **data):
            journal(history, kind, **data)
            if kind == "start" and data["plans"][0]["identity"]["start"] == self.tag:
                step("record")

        def make(*args):
            made = backend(*args)
            block = made.block

            def quiet(tag):
                self.next = tag
                if tag == self.tag:
                    step("quiet")

            def start(plans, *rest):
                name = plans[0]["identity"]["start"]
                self.starts[name] = END - h.time
                block(plans, *rest)
                if self.tag == "P.1" and name == "B.2":
                    h.time = END - left

            made.wait_quiet, made.block = quiet, start
            return made

        h.backend, h.bookings = make, query
        monkeypatch.setattr(answers, "fresh_dir", folder)
        monkeypatch.setattr(answers.History, "append", append)

    def run(self):
        return self.h.go(), self.h.verify()


@pytest.mark.parametrize("slow", ["quiet", "folder", "query", "record", "successor"])
def test_late_required_start_reaches_no_box(tmp_path, monkeypatch, slow):
    day = Day(tmp_path, monkeypatch, slow)
    assert day.run() == (2, 2)
    assert day.starts == {}


def test_exactly_6000_seconds_still_start(tmp_path, monkeypatch):
    day = Day(tmp_path, monkeypatch)
    assert day.run() == (0, 0)
    assert day.starts == dict.fromkeys(answers.ORDER, ROOM)


@pytest.mark.parametrize("slow", ["quiet", "folder", "query"])
def test_late_optional_start_is_skipped_and_the_day_passes(tmp_path, monkeypatch, slow):
    day = Day(tmp_path, monkeypatch, slow, tag="P.1")
    assert day.run() == (0, 0)
    assert list(day.starts) == ["D.1", "D.2", "B.1", "B.2"]


def test_start_of_the_report_is_refused(tmp_path, monkeypatch):
    """16:59:55 against a hand-back at 17:30:00 leaves 1,805 seconds."""
    day = Day(tmp_path, monkeypatch, left=1805)
    assert day.run() == (2, 2)
    assert day.starts == {}
