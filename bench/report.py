"""Summarizes the rows of results.jsonl: per arm, relay against each other arm, and relay's modes against solo, the
global table README.md shows between its two markers. It never imports bench.py, so reading results never starts a run."""
import random, statistics

START, END = "<!-- bench report -->", "<!-- /bench report -->"
MODES = {"fork": "efficient", "fork-speed": "fast"}
SOLO = "tuned"


def avg(xs):
    xs = list(xs)
    return statistics.mean(xs) if xs else float("nan")


def table(rs):
    """One line per arm: runs, passes, mean cost, mean minutes, mean judge scores, mean lines added."""
    lines = ["arm         runs  pass  $ mean  min mean  correct  quality  +lines"]
    for arm in dict.fromkeys(r["arm"] for r in rs):
        a = [r for r in rs if r["arm"] == arm]
        j = [s for r in a for s in r.get("judges", [])]
        lines.append(
            f"{arm:<10}  {len(a):>4}  {sum(r['tests_pass'] for r in a):>4}  {avg(r['cost_usd'] for r in a):>6.2f}  "
            f"{avg(r['seconds'] / 60 for r in a):>8.1f}  {avg(s['correctness'] for s in j):>7.1f}  "
            f"{avg(s['quality'] for s in j):>7.1f}  {avg(r['added'] for r in a):>6.0f}"
        )
    return "\n".join(lines)


def contrasts(rs, ours, draws=2000, cases=False):
    """Yields the arm `ours` against each other arm on the tasks both ran: that arm, the runs of both per task, then its
    cost ratio, time ratio and quality difference, as estimates and as 95% ranges from resampling each arm's runs per task
    and, with `cases`, the tasks too: one run per task has no spread of its own.

    Cost and time are its mean over the other arm's, pooled across tasks as a geometric mean; quality is its mean
    judged score minus the other's, averaged across tasks.
    """
    cells = {}
    for r in rs:
        cells.setdefault((r["task"], r["arm"]), []).append(r)
    mean, rng = statistics.mean, random.Random(0)
    quality = lambda runs: mean(s["quality"] for r in runs for s in r.get("judges", []))

    def point(cell, tasks, arm):
        ratio = lambda key: statistics.geometric_mean(
            [mean(r[key] for r in cell[t, ours]) / mean(r[key] for r in cell[t, arm]) for t in tasks])
        judged = [t for t in tasks if all(r.get("judges") for r in cell[t, ours] + cell[t, arm])]
        return ratio("cost_usd"), ratio("seconds"), mean(quality(cell[t, ours]) - quality(cell[t, arm]) for t in judged) if judged else float("nan")

    for arm in dict.fromkeys(a for _, a in cells):
        tasks = sorted(t for t, a in cells if a == arm and (t, ours) in cells)
        if arm == ours or not tasks:
            continue
        draw = lambda: rng.choices(tasks, k=len(tasks)) if cases else tasks
        boot = [point({k: rng.choices(v, k=len(v)) for k, v in cells.items()}, draw(), arm) for _ in range(draws)]
        ranges = [(q[0], q[-1]) for q in (statistics.quantiles(xs, n=40) for xs in zip(*boot))]
        yield arm, {t: (cells[t, ours], cells[t, arm]) for t in tasks}, point(cells, tasks, arm), ranges


def compare(rs, ours, draws=2000):
    """The arm `ours` against each other arm (see contrasts). It wins, as fixed before the full run, when it passes at
    least as often, scores at most 1 point lower, and the range of its cost or time ratio lies below 1."""
    lines = [f"{ours:<10}  tasks  pass ours/other   $ ratio [95%]       time ratio [95%]    quality diff [95%]   win"]
    for arm, runs, est, ranges in contrasts(rs, ours, draws):
        passes = [avg(r["tests_pass"] for pair in runs.values() for r in pair[i]) for i in (0, 1)]
        win = passes[0] >= passes[1] and not est[2] < -1 and (ranges[0][1] < 1 or ranges[1][1] < 1)
        # A single run gives no spread to resample, so its range says nothing.
        enough = all(len(side) > 1 for pair in runs.values() for side in pair)
        verdict = ("yes" if win else "no") if enough else "too few runs"
        lines.append(f"{arm:<10}  {len(runs):>5}  {passes[0]:>5.0%}/{passes[1]:<5.0%}  " + "  ".join(
            f"{e:>5.2f} [{lo:.2f}, {hi:.2f}]" for e, (lo, hi) in zip(est, ranges)) + f"  {verdict}")
    return "\n".join(lines)


def global_table(rs, draws=2000):
    """Markdown, one row per relay mode against solo, on runs of the current coordinator model (the latest row's): earlier
    models ran earlier versions of the skill, which no longer compare."""
    model = lambda r: next(w for line in r["agents"] for w in line.split() if w.startswith("claude-"))
    current = model(next(r for r in reversed(rs) if r["agents"]))
    rs = [r for r in rs if r["agents"] and model(r) == current]
    lines = ["| relay mode | time / solo [95%] | quota / solo [95%] | checks pass, relay / solo | correctness, relay / solo "
             "| quality, relay / solo | cases | runs |", "|---|---|---|---|---|---|---|---|"]
    for arm, mode in MODES.items():
        paired = [r for r in rs if r["arm"] in (arm, SOLO)]
        for _, runs, (cost, time, _), ranges in contrasts(paired, arm, draws, cases=True):
            sides = [[r for pair in runs.values() for r in pair[i]] for i in (0, 1)]
            both = lambda f, fmt: " / ".join(format(f(side), fmt) for side in sides)
            judged = lambda key: both(lambda side: avg(s[key] for r in side for s in r.get("judges", [])), ".1f")
            ratio = lambda e, lo_hi: f"{e:.2f} [{lo_hi[0]:.2f}, {lo_hi[1]:.2f}]"
            lines.append(f"| {mode} | {ratio(time, ranges[1])} | {ratio(cost, ranges[0])} | "
                         f"{both(lambda side: avg(r['tests_pass'] for r in side), '.0%')} | {judged('correctness')} | "
                         f"{judged('quality')} | {len(runs)} | {sum(map(len, sides))} |")
    return "\n".join(lines)


def report(rs, readme):
    """Prints every summary, ending with the global table, which replaces what README.md holds between its markers."""
    print("all tasks\n" + table(rs))
    for ours in ("relay", "fork", "fork-medium", "fork-speed"):
        if any(r["arm"] == ours for r in rs):
            print("\n" + compare(rs, ours))
    for name in sorted({r["task"] for r in rs}):
        print(f"\n{name}\n" + table([r for r in rs if r["task"] == name]))
    glob = global_table(rs)
    print("\nrelay against solo\n" + glob)
    head, start, rest = readme.read_text().partition(START)
    _, end, tail = rest.partition(END)
    if not (start and end):
        raise SystemExit(f"{readme} lacks the markers {START} and {END}")
    readme.write_text(f"{head}{START}\n{glob}\n{END}{tail}")
