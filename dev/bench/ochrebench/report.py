"""Turns `results.jsonl` into `report.md`, `report.html` and `summary.json`.

It says what was measured and nothing more: no total score, no winner. A difference that is not larger
than what an app shows against itself is a tie. A measure an app failed stays in the table as failed.
"""

import html
import json
import random
from pathlib import Path
from statistics import median

from .measures import ALL

RESAMPLES = 2000
LOSS, FAILED, OTHER_FAILED, WIN, TIE, NOTHING = "slower", "failed", "other failed", "faster", "tie", "not measured"
# Where Ochre is behind comes first.
RANK = [FAILED, LOSS, WIN, OTHER_FAILED, TIE, NOTHING]


def starts(lines):
    """Only values of starts that were finished; a run that was cut off leaves half a start behind."""
    done = {tuple(e["key"]) for e in lines if e["e"] == "done"}
    return [e for e in lines if e["e"] == "value" and tuple(e["key"]) in done]


def per_start(values):
    """One number per start (the median of its repeats): repeats within a start are not independent."""
    groups = {}
    for e in values:
        groups.setdefault(tuple(e["key"]), []).append(e["value"])
    return [median(v) for _, v in sorted(groups.items())]


def noise(numbers, seed=1):
    """How far the app differs from itself: the 95th percentile of the difference between the medians of
    two random halves of its own starts. With under four starts, the full spread."""
    if len(numbers) < 2:
        return None
    if len(numbers) < 4:
        return max(numbers) - min(numbers)
    rng, found = random.Random(seed), []
    for _ in range(RESAMPLES):
        mixed = rng.sample(numbers, len(numbers))
        half = len(mixed) // 2
        found.append(abs(median(mixed[:half]) - median(mixed[half:])))
    return sorted(found)[int(RESAMPLES * 0.95)]


def p90(numbers):
    numbers = sorted(numbers)
    return numbers[min(len(numbers) - 1, int(len(numbers) * 0.9))]


def side(values):
    """One app's part of a row."""
    first = [e["value"] for e in values if e.get("first") and e["value"] is not None]
    warm = [e for e in values if not e.get("first")]
    good = [e for e in warm if e["value"] is not None]
    bad = [e for e in warm if e["value"] is None]
    # A measure taken in one start only has nothing but its first values.
    only_first = not warm and bool(values)
    if only_first:
        good, bad = [e for e in values if e["value"] is not None], [e for e in values if e["value"] is None]
    all_ = [e["value"] for e in good]
    numbers = per_start(good)
    failed = bool(bad) and len(bad) >= len(good)
    return {
        "median": median(numbers) if numbers else None, "p90": p90(all_) if all_ else None,
        "low": min(numbers) if numbers else None, "high": max(numbers) if numbers else None,
        "starts": len(numbers), "values": len(all_), "first": median(first) if first and not only_first else None,
        "noise": noise(numbers), "failed": failed, "failures": len(bad), "tries": len(bad) + len(good),
        "why": sorted({e["why"] for e in bad if e.get("why")}),
    }


def rows(lines, ours="ochre", other="t3", frame_ms=1000 / 60):
    values, out = starts(lines), []
    for m in ALL:
        a, b = (side([e for e in values if e["measure"] == m.id and e["app"] == app]) for app in (other, ours))
        row = {"id": m.id, "title": m.title, "unit": m.unit, "aside": m.aside, "higher_is_better": m.higher_is_better, other: a, ours: b, "floor": None, "difference": None}
        if a["tries"] == b["tries"] == 0:
            row["result"] = NOTHING
        elif a["failed"] and b["failed"]:
            row["result"] = FAILED
        elif b["failed"]:
            row["result"] = FAILED
        elif a["failed"]:
            row["result"] = OTHER_FAILED
        elif a["median"] is None or b["median"] is None:
            row["result"] = NOTHING
        else:
            # A size on disk is counted, not sampled: it has no noise, and under 1 % is still a tie.
            counted = m.id.startswith("size.")
            floors = [s["median"] / 100 if counted else s["noise"] for s in (a, b)]
            # A screen shows nothing between two pictures, so one picture is the finest step there is.
            step = frame_ms if m.unit == "ms" else 0
            difference = b["median"] - a["median"]
            row["difference"] = difference / a["median"] * 100 if a["median"] else None
            if None in floors:
                row["result"] = NOTHING
                row["note"] = "one start each: no noise floor, so no comparison"
            else:
                row["floor"] = max(*floors, step)
                if abs(difference) <= row["floor"]:
                    row["result"] = TIE
                else:
                    row["result"] = WIN if (difference > 0) == m.higher_is_better else LOSS
        out.append(row)
    return out


def findings(table, lines, ours="ochre", other="t3"):
    """What a reader must know beside the table."""
    out = []
    for r in table:
        a, b = r[other], r[ours]
        if r["id"].endswith(".agent_cpu") and r["floor"] is not None and r["result"] != TIE and abs(r["difference"]) > 10:
            out.append(f"{r['title']}: the agents did not cost the same under both apps ({number(a['median'])} against {number(b['median'])} {r['unit']}). They got the same work, so one app drives them differently; until that is explained, the two rows on this load are not a fair pair.")
        for name, s in ((other, a), (ours, b)):
            if s["failures"] and not s["failed"]:
                out.append(f"{r['title']}: {TITLES[name]} failed {s['failures']} of {s['tries']} times ({'; '.join(s['why'])}); the numbers are from the other times.")
    done = {tuple(e["key"]) for e in lines if e["e"] == "done"}
    for why in sorted({(e["app"], e["why"]) for e in lines if e["e"] == "problem" and tuple(e["key"]) in done}):
        out.append(f"{TITLES.get(why[0], why[0])}: {why[1]}.")
    if thrown := sum(e["e"] == "discarded" for e in lines):
        out.append(f"{thrown} starts were thrown away and repeated because other programs used the CPU.")
    return out


TITLES = {"t3": "T3 Code", "ochre": "Ochre"}


def number(x):
    if x is None:
        return "–"
    if abs(x) >= 100:
        return f"{x:,.0f}"
    return f"{x:.1f}" if abs(x) >= 1 else f"{x:.2f}"


def result_words(row):
    d = row["difference"]
    if row["result"] == FAILED:
        return "both failed" if row["t3"]["failed"] else "**Ochre failed**"
    if row["result"] == OTHER_FAILED:
        return "**T3 Code failed**"
    if row["result"] == NOTHING:
        return row.get("note", "not measured")
    words = f"{d:+.0f} %" if d is not None else "–"
    if row["result"] == TIE:
        return f"tie ({words})"
    if row["aside"]:
        return words
    return f"{'Ochre better' if row['result'] == WIN else '**Ochre worse**'} ({words})"


def cell(s):
    if s["failed"]:
        return f"failed ({s['failures']} of {s['tries']})"
    return number(s["median"])


def ordered(table, aside):
    picked = [r for r in table if r["aside"] == aside and r["result"] != NOTHING or (r["aside"] == aside and r.get("note"))]
    if aside:
        return picked
    size = lambda r: -abs(r["difference"] or 0)
    return sorted(picked, key=lambda r: (RANK.index(r["result"]), size(r)))


LIMITS = """- One PC. Another graphics card, disk or Windows version can turn the order of close results.
- Times end when the picture stands still, so an animation counts as waiting.
- "First" is the first start of a run. Only a restart of the PC empties every cache, and that was not done.
- Features, answer quality, phone clients, macOS and Linux were not compared.
- The conversations are made up, and the agent talks to a scripted local server; no real model was used."""


def markdown(facts, table, notes):
    v = facts["versions"]
    out = [
        "## Ochre and T3 Code, measured", "",
        f"Ochre {v['ochre']} and T3 Code {v['t3']}, {facts['date']}, {facts['pc']}. Plan: {facts['plan']}, data: {facts['size']}.", "",
        "Medians. Less is better unless the row says otherwise. The noise floor is how far an app differs from itself; a smaller difference is a tie. Rows where Ochre is behind come first.", "",
        "| Measure | T3 Code | Ochre | Unit | Difference | Noise floor |", "| --- | ---: | ---: | --- | --- | ---: |",
    ]
    for r in ordered(table, False):
        title = r["title"] + (" (more is better)" if r["higher_is_better"] else "")
        out.append(f"| {title} | {cell(r['t3'])} | {cell(r['ochre'])} | {r['unit']} | {result_words(r)} | {number(r['floor'])} |")
    if missing := [r["title"] for r in table if r["result"] == NOTHING and not r["aside"] and not r.get("note")]:
        out += ["", f"Not measured in this run: {'; '.join(missing)}."]
    if beside := ordered(table, True):
        out += ["", "Beside the comparison: what the agents and tools used, and what only one app does.", "", "| | T3 Code | Ochre | Unit | Difference |", "| --- | ---: | ---: | --- | --- |"]
        for r in beside:
            out.append(f"| {r['title']} | {cell(r['t3'])} | {cell(r['ochre'])} | {r['unit']} | {result_words(r)} |")
    if notes:
        out += ["", "What to know about these numbers:", "", *(f"- {n}" for n in notes)]
    failed = [f"- {r['title']}, {TITLES[a]}: {'; '.join(r[a]['why']) or 'no reason given'}" for r in table for a in ("t3", "ochre") if r[a]["failed"]]
    if failed:
        out += ["", "Failures:", "", *failed]
    out += ["", "Limits:", "", LIMITS, ""]
    return "\n".join(out)


STYLE = """:root{color-scheme:light dark;--fg:#1b1b1a;--soft:#6a6964;--line:#dddbd3;--bg:#fcfcfb;--t3:#2a78d6;--ochre:#b8740c}
@media(prefers-color-scheme:dark){:root{--fg:#ecebe6;--soft:#a3a199;--line:#393833;--bg:#1a1a19;--t3:#5b9bea;--ochre:#d9962f}}
body{font:15px/1.5 system-ui,sans-serif;color:var(--fg);background:var(--bg);max-width:1000px;margin:2rem auto;padding:0 1rem}
table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}td,th{padding:.4rem .6rem;border-bottom:1px solid var(--line);text-align:left}
.n{text-align:right}.scroll{overflow-x:auto}figure{margin:1.6rem 0}figcaption{font-weight:600}small,.soft{color:var(--soft)}
text{fill:var(--fg);font:13px system-ui,sans-serif}.key i{display:inline-block;width:.8em;height:.8em;border-radius:50%;margin:0 .3em 0 1em}"""


def chart(row):
    """Every start as a dot, the median as a line: the spread is part of the answer."""
    points = {a: row["points"][a] for a in ("t3", "ochre")}
    top = max([*points["t3"], *points["ochre"], 1e-9]) * 1.05
    out = [f'<svg viewBox="0 0 760 84" role="img" aria-label="{html.escape(row["title"])}">']
    for i, a in enumerate(("t3", "ochre")):
        y = 20 + i * 30
        x = lambda v: 90 + v / top * 580
        out.append(f'<text x="0" y="{y + 5}">{TITLES[a]}</text><line x1="90" x2="670" y1="{y}" y2="{y}" stroke="var(--line)"/>')
        out += [f'<circle cx="{x(v):.1f}" cy="{y}" r="4.5" fill="var(--{a})" fill-opacity=".45"><title>{number(v)} {row["unit"]}</title></circle>' for v in points[a]]
        m = row[a]["median"]
        out.append(f'<line x1="{x(m):.1f}" x2="{x(m):.1f}" y1="{y - 11}" y2="{y + 11}" stroke="var(--{a})" stroke-width="3"/><text x="680" y="{y + 5}">{number(m)} {row["unit"]}</text>')
    out.append(f'<text x="90" y="80" style="fill:var(--soft)">0</text></svg>')
    return "".join(out)


def page(facts, table, notes, lines):
    values = starts(lines)
    for r in table:
        r["points"] = {a: per_start([e for e in values if e["measure"] == r["id"] and e["app"] == a and e["value"] is not None]) for a in ("t3", "ochre")}
    body, in_table, in_list = [], False, False
    # The page is the Markdown report with the charts and the raw numbers added, so the two cannot differ.
    for line in markdown(facts, table, notes).splitlines():
        text = html.escape(line)
        while "**" in text:
            text = text.replace("**", "<b>", 1).replace("**", "</b>", 1)
        if in_table and not line.startswith("|"):
            body.append("</table></div>")
            in_table = False
        if in_list and not line.startswith("- "):
            body.append("</ul>")
            in_list = False
        if line.startswith("| ---"):
            continue
        if line.startswith("|"):
            cells = [c.strip() for c in text.strip("|").split(" | ")]
            tag = "td" if in_table else "th"
            if not in_table:
                body.append('<div class="scroll"><table>')
                in_table = True
            body.append("<tr>" + "".join(f'<{tag}{" class=n" if i in (1, 2, 5) else ""}>{c}</{tag}>' for i, c in enumerate(cells)) + "</tr>")
        elif line.startswith("- "):
            body.append(("" if in_list else "<ul>") + f"<li>{text[2:]}</li>")
            in_list = True
        elif line.startswith("## "):
            body.append(f"<h1>{text[3:]}</h1>")
        elif line:
            body.append(f"<p>{text}</p>")
    if in_list:
        body.append("</ul>")
    differ = [r for r in ordered(table, False) if r["result"] in (WIN, LOSS)]
    if differ:
        body.append('<h2>Where they differ</h2><p class="key soft">One dot per start, the line is the median.<i style="background:var(--t3)"></i>T3 Code<i style="background:var(--ochre)"></i>Ochre</p>')
        body += [f"<figure><figcaption>{html.escape(r['title'])}{' (more is better)' if r['higher_is_better'] else ''}</figcaption>{chart(r)}</figure>" for r in differ]
    body.append('<h2>All numbers</h2><div class="scroll"><table><tr><th>Measure<th>App<th class=n>Median<th class=n>90th percentile<th class=n>Lowest<th class=n>Highest<th class=n>First start<th class=n>Starts<th class=n>Values</tr>')
    for r in table:
        for a in ("t3", "ochre"):
            s = r[a]
            if s["tries"]:
                cells = [s["median"], s["p90"], s["low"], s["high"], s["first"]]
                body.append(f"<tr><td>{html.escape(r['title'])}, {r['unit']}<td>{TITLES[a]}" + "".join(f"<td class=n>{number(c)}" for c in cells) + f"<td class=n>{s['starts']}<td class=n>{s['values']}</tr>")
    body.append("</table></div>")
    return f'<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>Ochre and T3 Code, measured</title><style>{STYLE}</style><body>{"".join(body)}</body></html>'


def write(folder):
    folder = Path(folder)
    from .runner import Results

    lines = Results(folder).read()
    facts = next((e for e in lines if e["e"] == "head"), None)
    if not facts:
        raise SystemExit(f"no results in {folder}")
    table = rows(lines, frame_ms=1000 / (facts.get("hz") or 60))
    notes = findings(table, lines)
    (folder / "report.md").write_text(markdown(facts, table, notes), encoding="utf-8", newline="\n")
    (folder / "report.html").write_text(page(facts, table, notes, lines), encoding="utf-8", newline="\n")
    (folder / "summary.json").write_text(json.dumps({"facts": facts, "rows": table, "findings": notes}, indent=1), encoding="utf-8", newline="\n")
    return table
