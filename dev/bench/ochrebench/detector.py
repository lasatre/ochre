"""When was it done: reads the helper's list of changed tiles per frame.

The picture at the end of the watched span is the answer; "done" is the first frame from which the
picture stays within a few tiles of that answer. So a placeholder that is replaced later does not count,
nor does a flash of the right content that goes away again. A small part that never rests (a caret, a
spinner) is left out; if a large part never rests, there is no answer, and the caller is told so.
"""

from dataclasses import dataclass

# A caret or a clock may differ from the final picture without the view being unfinished.
TOLERANCE = 3
QUIET_MS = 500
RESTLESS_SHARE = 0.03


@dataclass
class Settled:
    first: float | None  # the first visible reaction
    done: float | None
    why: str | None = None  # why there is no `done`


class Screen:
    def __init__(self, events):
        self.size = None
        self.frames = []
        for e in events:
            if e["e"] == "size":
                # After a new size every tile is reported again.
                self.size = e
            elif e["e"] == "f":
                self.frames.append((e["t"], dict(map(tuple, e["c"]))))

    def tiles(self, rect=None):
        """The tiles a rectangle `(x, y, width, height)` in window pixels touches."""
        n, w, h = self.size["tile"], self.size["w"], self.size["h"]
        across, down = -(-w // n), -(-h // n)
        x, y, rw, rh = rect or (0, 0, w, h)
        return {
            row * across + column
            for row in range(max(0, int(y // n)), min(down, int(-(-(y + rh) // n))))
            for column in range(max(0, int(x // n)), min(across, int(-(-(x + rw) // n))))
        }

    def settled(self, begin, end, rect=None, quiet=QUIET_MS, tolerance=TOLERANCE):
        """What happened in `rect` after `begin`, watched until `end`."""
        area = self.tiles(rect)
        state = {}
        for t, changed in self.frames:
            if t < begin:
                state.update((k, v) for k, v in changed.items() if k in area)
        before = dict(state)
        span = [(t, {k: v for k, v in c.items() if k in area}) for t, c in self.frames if begin <= t <= end]
        restless = {k for t, c in span if t > end - quiet for k in c}
        if len(restless) > max(tolerance, len(area) * RESTLESS_SHARE):
            return Settled(self._first(before, span, set(), tolerance), None, "still changing when the watch ended")
        for _, changed in span:
            state.update(changed)
        final = state
        first = self._first(before, span, restless, tolerance)
        if first is None:
            return Settled(None, None, "nothing changed")
        now, wrong = before, {k for k in final if k not in restless and before.get(k) != final[k]}
        done = begin if len(wrong) <= tolerance else None
        for t, changed in span:
            for k, v in changed.items():
                if k in restless:
                    continue
                now[k] = v
                (wrong.discard if final[k] == v else wrong.add)(k)
            if len(wrong) > tolerance:
                done = None
            elif done is None:
                done = t
        # It may have looked the same before and after, with something else in between.
        return Settled(first, max(done, first))

    @staticmethod
    def _first(before, span, restless, tolerance):
        now, differs = dict(before), set()
        for t, changed in span:
            for k, v in changed.items():
                now[k] = v
                if k not in restless:
                    (differs.discard if before.get(k) == v else differs.add)(k)
            if len(differs) > tolerance:
                return t
        return None

    def first_change(self, begin, rect, tolerance=0):
        """The first frame after `begin` that differs in `rect`: one typed letter is a single tile."""
        area = self.tiles(rect)
        for t, changed in self.frames:
            if t >= begin and sum(k in area for k in changed) > tolerance:
                return t
        return None

    def cadence(self, begin, end, rect=None):
        """Pictures per second that changed something in `rect`, and the longest wait between two."""
        area = self.tiles(rect)
        times = [t for t, c in self.frames if begin <= t <= end and any(k in area for k in c)]
        if len(times) < 2:
            return None
        gaps = sorted(b - a for a, b in zip([begin, *times], [*times, end]))
        return {
            "fps": len(times) / (end - begin) * 1000,
            "longest_gap_ms": gaps[-1],
            "p95_gap_ms": gaps[min(len(gaps) - 1, int(len(gaps) * 0.95))],
        }
