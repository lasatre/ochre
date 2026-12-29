# Ochre against T3 Code

Measures the installed Ochre and the installed T3 Code desktop app on one Windows PC, from outside, with
the same made-up data and the same scripted agent. No real model, account or conversation is used.

## Before a run

- Python 3.12 or later, started by its full path (not the `WindowsApps` alias), git, Rust once for the helper, and `claude`.
- Build the helper: `cargo build --release` in `dev/bench/helper`. It is a workspace of its own and never part of the app.
  With another target folder, set `OCHRE_BENCH_HELPER` to `ochre-bench-helper.exe`.
- Install the two release builds that are to be compared, on the same day. Close both apps.
- Use a plain terminal, not one inside Ochre or T3 Code. On mains power, with nothing else running.
- Choose an empty folder for `--out` that is not in your user profile, on a local disk with about 10 GB free.

## Running

```
python.exe bench.py dry-run --out <folder>                 # two stand-in programs, no window, about a minute
python.exe bench.py smoke --out <folder> --windows     # each app once, and what it changed outside its folder
python.exe bench.py run --out <folder> --quick --windows # under 10 minutes
python.exe bench.py run --out <folder> --full  --windows # about 4 hours
python.exe bench.py run --out <folder> --leak  --windows # about 4 hours: memory growth
python.exe bench.py report --out <folder>                   # write the report again
```

`--size large` uses 450 threads and 45,000 items instead of 40 and 1,900. Without `--windows` nothing opens.
`--real-input` moves the real pointer and presses real keys, only while a measured window is in front.
`OCHRE_BENCH_AT=x,y` puts the measured windows there, on another screen for example.
Ctrl+C stops a run and ends what it started; the same command goes on where it stopped. A start during
which other programs used over 10 % of the CPU for five seconds is thrown away and repeated; after six in a row the run stops.

The folder then holds `report.md`, `report.html`, `summary.json`, `results.jsonl` (every single value) and
`raw/` (every process, sample and frame). **Do not publish `raw/`**: it has paths and command lines of the PC.

## What the numbers mean

| Rows | Meaning |
| --- | --- |
| Start | From just before Windows is asked for the program until the first picture, until the thread list stands still, and until the whole window does. |
| Open, Search | From the click or the text until the watched part of the window has its final picture. Placeholders and animations count as waiting. |
| Scrolling | Pictures that changed something, per second, and the longest wait between two, with 30 wheel steps a second. |
| Typing | From the key until the message field changes. |
| Memory | Private bytes, the median over the watched time. GPU memory is what Windows' own counters report. |
| At rest | CPU time and context switches ("wake-ups") per second with nothing happening. |
| Agents writing | 1, 4 or 8 `claude` programs get scripted answers at a fixed pace. CPU and memory are the app's alone. |

CPU time is counted in processor cycles. Windows' own CPU times charge a whole clock tick (15.6 ms) to whatever runs
when the clock ticks, which is just when timers wake a program at rest.

"Of the app" is the program itself with its browser and server processes. Tools it starts (git, shells), the
agents, and what agents start are counted apart by parent chain and program path; `ochrebench/groups.py` has the
rules. The agents' part must come out equal for both apps. If not, the report says so.

The **noise floor** is how far an app differs from itself: the 95th percentile of the difference between two
random halves of its own starts, and never less than one screen picture. Every round runs A B B A, so drift hits
both. A smaller difference is a tie. The first start of each app is shown apart.

## What is not comparable

- Features, answer quality, phones, macOS and Linux.
- The import exists only in Ochre. It stands beside the comparison, not in it.
- Sizes: T3 Code ships a browser; Ochre uses the WebView2 that belongs to Windows and loads it when needed.
- GPU memory: shared between programs by Windows, and drivers report it differently.
- Wake-ups count every context switch, also those of threads that only wait for each other.
- A made-up thread keeps T3's own form of tool inputs. Ochre's importer reads them only as text, so the details
  of some tool steps are missing in Ochre and it has a little less to draw.

Not built: the pull request page. Both apps ask GitHub's tools for different things, and a stand-in that is fair to
both needs recorded answers for each.

## Traps

- T3 Code's packaged app ignores `T3CODE_DESKTOP_USER_DATA_DIR`. Its profile and its single-instance lock follow
  `APPDATA`, so that is what is redirected.
- On its first start in a new home T3 Code puts its command on the user's PATH in the registry. The settings file
  and the marker written by `isolate.prepare_t3` prevent it. `smoke` checks.
- T3 Code runs the user's PowerShell profile at start to learn the PATH. It cannot be switched off.
- `python` can be the install manager's alias, which **installs** a Python for a profile it does not know. Measured
  apps get a PATH whose first `python` only prints an error, and this tool never looks the name up.
- `ochre import-t3` leaves Ochre's host running. It is started in a job that ends with the import.
- T3 Code deletes the tool steps of threads idle for 30 days. The made-up dates are younger, and a seed older than
  three days is refused.
- T3 Code refuses a database newer than itself. The made-up one has the form of migration 160 and is brought up to
  date by the first start; an app older than that cannot be measured.
- Controls are found once, in a start of their own, through T3's debugging port and through UI Automation for Ochre.
  The measured starts have neither, because both cost something. `<app>/map.json` shows what was found.
- Clicks and keys are window messages unless `--real-input` is given. Compare the two once; if they differ by more
  than the noise floor, trust the real one.
- The helper scans all processes once a second, which takes about 1 % of one core. Watching the window costs more
  while a lot moves, the same for both.

## Tests

`python.exe -m unittest discover -s tests`, and `cargo test` in `helper`. Some need a variable:

| Variable | For |
| --- | --- |
| `OCHRE_BENCH_SCRATCH` | a folder outside the profile; needed by the next two and the adapter tests |
| `OCHRE_BENCH_CLAUDE` | a **copy** of `claude.exe` outside the profile: proves that it reads nothing from the real one |
| `OCHRE_BENCH_OCHRE` | an `ochre.exe`, for the import |
| `OCHRE_BENCH_KEEP` | a folder that keeps the dry run's results and report |

`node t3check/t3.mjs verify <T3 checkout> <statev2.sqlite>` runs T3's own migrations on a copy of the made-up
database and reads every row with T3's own schemas. `NOTICE-T3.md` lists what was taken from T3 Code (MIT).
