"""From the sampler's lines to memory, CPU time and wake-ups per group over a span of time."""

import bisect
import json
from collections import defaultdict

from . import groups


class Trace:
    def __init__(self, events, app):
        self.procs = [e for e in events if e["e"] == "proc"]
        self.sorted = groups.sort(self.procs, app)
        self.exits = {(e["pid"], e["created"]): e for e in events if e["e"] == "exit"}
        self.samples = [e for e in events if e["e"] == "s"]
        self.gpu = [e for e in events if e["e"] == "gpu"]
        self.marks = {e["text"]: e["t"] for e in events if e["e"] == "mark"}
        self.end = next((e for e in events if e["e"] == "end"), None)
        self.start = next((e["t"] for e in events if e["e"] == "start"), None)
        self.history = defaultdict(lambda: ([], []))
        for s in self.samples:
            for pid, created, cpu, private, switches in s["p"]:
                times, values = self.history[pid, created]
                times.append(s["t"])
                values.append((cpu, switches))
        for key, e in self.exits.items():
            times, values = self.history[key]
            times.append(max(e["at"], times[-1] if times else e["at"]))
            values.append((e["cpu_ms"], e["switches"]))

    @classmethod
    def read(cls, path, app):
        with open(path, encoding="utf-8") as f:
            return cls([json.loads(line) for line in f if line.strip()], app)

    def _at(self, key, t):
        times, values = self.history[key]
        i = bisect.bisect_right(times, t)
        return values[i - 1] if i else (0.0, 0)

    def work(self, begin, end):
        """CPU ms and context switches per group between two times, ended processes included."""
        out = {g: {"cpu_ms": 0.0, "switches": 0} for g in groups.GROUPS}
        for key in self.history:
            if key not in self.sorted:
                continue
            (c0, s0), (c1, s1) = self._at(key, begin), self._at(key, end)
            slot = out[self.sorted[key].group]
            slot["cpu_ms"] += c1 - c0
            slot["switches"] += s1 - s0
        return out

    def memory(self, begin, end):
        """Private and GPU bytes per group: the median over the span's samples."""
        private, gpu = defaultdict(list), defaultdict(list)
        for s in self.samples:
            if begin <= s["t"] <= end:
                sums = dict.fromkeys(groups.GROUPS, 0)
                for pid, created, _, bytes_, _ in s["p"]:
                    sums[self.sorted[pid, created].group] += bytes_
                for g, v in sums.items():
                    private[g].append(v)
        newest = {}
        for pid, created in sorted(self.sorted, key=lambda k: k[1]):
            newest[pid] = self.sorted[pid, created].group
        for s in self.gpu:
            if begin <= s["t"] <= end:
                sums = dict.fromkeys(groups.GROUPS, 0)
                for pid, dedicated, shared in s["p"]:
                    if pid in newest:
                        sums[newest[pid]] += dedicated + shared
                for g, v in sums.items():
                    gpu[g].append(v)
        return {g: {"private": _median(private[g]), "gpu": _median(gpu[g])} for g in groups.GROUPS}

    def outside(self, begin, end):
        """CPU of unrelated programs in percent of one core: the highest five-sample mean."""
        load = [s["outside"] for s in self.samples if begin <= s["t"] <= end]
        if not load:
            return 0.0
        n = min(5, len(load))
        return max(sum(load[i : i + n]) / n for i in range(len(load) - n + 1))

    def problems(self, begin, end):
        """Why these numbers may not be used, as sentences."""
        found = []
        work, memory = self.work(begin, end), self.memory(begin, end)
        lost = [self.sorted[k].chain[-1] for k in self.sorted if self.sorted[k].group == groups.UNSORTED]
        total = sum(w["cpu_ms"] for w in work.values())
        if total and work[groups.UNSORTED]["cpu_ms"] > total / 100:
            found.append(f"unsorted processes used over 1 % of the CPU time: {', '.join(sorted(set(lost)))}")
        whole = sum(m["private"] or 0 for m in memory.values())
        if whole and (memory[groups.UNSORTED]["private"] or 0) > whole / 100:
            found.append(f"unsorted processes hold over 1 % of the memory: {', '.join(sorted(set(lost)))}")
        if self.end and self.end["job_cpu_ms"] - self.end["known_cpu_ms"] > max(50, self.end["job_cpu_ms"] / 100):
            found.append(f"{self.end['job_cpu_ms'] - self.end['known_cpu_ms']:.0f} ms of CPU time belong to processes that ended unseen")
        return found

    def listing(self):
        """Every process with its group, for the raw data and for a person to check the sorting."""
        for p in sorted(self.procs, key=lambda p: p["created"]):
            s = self.sorted[p["pid"], p["created"]]
            yield {"group": s.group, "why": s.why, "chain": " > ".join(s.chain), "cmd": p["cmd"]}


def _median(values):
    if not values:
        return None
    values = sorted(values)
    n = len(values)
    return values[n // 2] if n % 2 else (values[n // 2 - 1] + values[n // 2]) / 2
