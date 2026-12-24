"""The prompts of the streaming measures: 1, 4 or 10 agents doing the same thing at the same time."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Load:
    agents: int
    prompt: str
    # What one agent's turn lasts at the scripted speed, without the time its tools take.
    seconds: float


def stream(agents, seconds, gap=20):
    count = round(seconds * 1000 / gap)
    return Load(agents, f"Write a long note. [[bench stream={count} gap={gap}]]", seconds)


def work(agents, rounds, seconds_each=3, gap=20):
    count = round(seconds_each * 1000 / gap)
    return Load(agents, f"Work through the list. [[bench work={rounds} stream={count} gap={gap}]]", seconds_each * (rounds + 1))


def threads_for(info, agents):
    """The threads the agents run in: short ones, each in another project as long as there are any."""
    short = sorted((t for t in info["threads"] if not t["title"].startswith("Long history")), key=lambda t: t["title"])
    seen, first, rest = set(), [], []
    for t in short:
        (rest if t["root"] in seen else first).append(t)
        seen.add(t["root"])
    chosen = (first + rest)[:agents]
    if len(chosen) < agents:
        raise SystemExit(f"the seed has too few threads for {agents} agents")
    return chosen


def same_work(a, b):
    """What differs between two request logs, as sentences; the agents must have done the same."""
    def shape(log):
        scripted = [r for r in log if r["e"] == "request" and r["stream"] and r["pieces"] > 2]
        return {"answers": len(scripted), "pieces": sum(r["pieces"] for r in scripted), "tool calls": sum(bool(r["tool"]) for r in scripted), "cut off": sum(r["e"] == "cut" for r in log)}

    one, two = shape(a), shape(b)
    return [f"{k}: {one[k]} against {two[k]}" for k in one if one[k] != two[k]]
