#!/usr/bin/env python3
# Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
"""Compares ways of working on the same real tasks: cost at list prices, wall time and quality.

Tasks are read from bench/tasks.toml, which is not published: each of its tables names a `repo` and either a `prompt`
with a `handoff` file, or a `commit` to replay with its `plan` and `sections`.

  bench.py run TASK REP [ARM...]   runs the candidate arms, or those named, on TASK (tasks.toml) and appends one row per run to
                          results.jsonl
  bench.py resume RUN       continues a run cut short, from its saved diff and conversation
  bench.py say RUN TEXT     sends TEXT to a running run, as the owner adding an instruction mid-task
  bench.py judge TASK     scores every run of TASK blind, in one judgment so that their scores compare; each call adds one
  bench.py chain TASK     starts every arm of TASK from the winner of the task it runs `after`
  bench.py report         averages per arm, overall and per task, and swarp against each other arm with 95% ranges,
                          ending with swarp's modes against solo, which it writes into README.md (report.py)

Every arm starts from the same model (`MODEL`) under the owner's own Claude Code settings; only the last line of the
brief, access to the Agent tool and the effort differ. The skill chooses its helpers' models.
"""
import json, os, random, re, shutil, statistics, subprocess, sys, time, tomllib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
RESULTS = HERE / "results.jsonl"
WORK = Path.home() / ".cache/swarp-bench"
# One arm at a time: two parallel Playwright + Cargo + Wrangler runs contend on a 16 GB machine and skew wall times.
JOBS = 1
TIMEOUT_S = 3600
MODEL = "opus"  # default when a task sets no `model`; Fable until 2026-12-23, when it began to need paid credits
ARMS = {
    "solo": ("Do all the work yourself.", True),
    "subagents": ("Delegate the work to subagents with the Agent tool, choosing the model and effort of each.", False),
    "agents": ("Use swarp, and run every worker with `swarp work` on the model claude-opus or claude-sonnet, never as a subagent.", True),
    "swarp": ("Use swarp.", False),
    # `swarp` rows ran an early skill whose workers started without the coordinator's context; `fork` ran an abandoned
    # mode that favoured quota; `fork-speed` ran the skill whose agents kept the board themselves, as lines of a file;
    # `queue` runs the skill as it is now, whose board `swarp next` keeps.
    "fork": ("Use swarp.", False),
    "fork-speed": ("Use swarp.", False),
    "queue": ("Use swarp.", False),
    "v2": ("Use swarp.", False),
    "v3": ("Use swarp.", False),
    "v4": ("Use swarp.", False),
    "v5": ("Use swarp.", False),
    "v6": ("Use swarp.", False),
    "v7": ("Use swarp.", False),
    # One agent alone with the goals and working rules swarp gives its coordinator and workers, so that swarp's gain is
    # measured beyond what the same prompt alone achieves.
    "tuned": ("Do all the work yourself, in the least time, with the best code quality, which means the fewest lines that "
              "stay correct and readable. Read only what the change needs, let only failures and the last lines of command "
              "output reach your context, run only the checks your change touches while working and the full suite once "
              "at the end.", True),
}
ARMS["tuned-medium"], ARMS["fork-medium"] = ARMS["tuned"], ARMS["fork"]
# Thinking is about two thirds of what a lone agent writes at high effort, and writing most of its time: these arms
# tell what medium effort alone is worth.
MEDIUM = {"tuned-medium", "fork-medium"}
# The arms still in the running: the others lost clearly on every replayed task.
CANDIDATES = ["v7", "tuned"]
UNATTENDED = "You run unattended and nobody can answer a question. Finish the whole task, with every worker you started finished, then commit it."
DISPOSABLE = "This directory is a disposable copy made to compare ways of working: change nothing outside it, install nothing and restart no service."


def sh(cmd, cwd, timeout=None, env=None):
    p = subprocess.run(cmd, cwd=cwd, shell=isinstance(cmd, str), env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=timeout)
    return p.returncode, p.stdout  # interleaved, so a failure's tail is its last lines and not stderr's


def git(cwd, *args):
    return subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True, check=True).stdout


def task(name):
    """A replayed commit, or a live task (`prompt`) that starts from a copy of the project as it stands."""
    t = tomllib.loads((HERE / "tasks.toml").read_text())[name]
    t["name"], t["repo"] = name, Path(t["repo"]).expanduser()
    t["tests"] = git(t["repo"], "show", "--name-only", "--format=", t["commit"], "--", "tests/").split() if "commit" in t else []
    return t


def brief(t):
    """The task as the judge reads it, and as a replay's runs get it: the plan sections the commit was built from, as
    they stood at its parent, and what is already done. A live task's runs get only its prompt; the judge also reads the
    project's handoff as the runs found it."""
    if "prompt" in t:
        return f"{t['prompt']}\n\nThe project's {t['handoff']} as the runs found it:\n\n{(WORK / (t['name'] + '.handoff.md')).read_text()}"
    out, level = [], None
    for line in git(t["repo"], "show", f"{t['commit']}~1:{t['plan']}").splitlines():
        depth = len(line) - len(line.lstrip("#")) if line.startswith("#") else None
        if level and (line == "---" or (depth and depth <= level)):
            level = None
        if any(line.startswith(s) for s in t["sections"]):
            level = depth
        if level:
            out.append(line)
    done = f"The tests of Step 1 are already written in {', '.join(t['tests'])}: make them and the whole test suite pass without changing them."
    return f"Implement this part of the plan in {t['plan']}.\n\n" + "\n".join(out) + f"\n\n{done}"


def commit(wt, message):
    git(wt, "add", "-A")
    git(wt, "-c", "user.name=bench", "-c", "user.email=bench@localhost", "commit", "-qn", "--allow-empty", "-m", message)


def setup(t, wt):
    remove(t, wt)
    if "prompt" in t:
        # A copy without remotes, so that nothing can be pushed, beside links to the projects it reaches by relative path.
        subprocess.run(["cp", "-a", "--reflink=auto", str(t["repo"]), str(wt)], check=True)
        # The owner's uncommitted work stays out, ignored build state stays in; `pin` keeps every arm on one commit.
        git(wt, "reset", "-q", "--hard", t.get("pin", "HEAD"))
        git(wt, "clean", "-qfd")
        shutil.rmtree(wt / ".swarp", ignore_errors=True)  # the project's own `swarp work` ledger and saved sessions
        shutil.rmtree(wt / ".git" / "worktrees", ignore_errors=True)  # sever links to the owner's real worktrees
        for r in git(wt, "remote").split():
            git(wt, "remote", "remove", r)
        for s in t.get("siblings", []):
            if not (WORK / s).exists():
                (WORK / s).symlink_to(t["repo"].parent / s)
        commit(wt, "starting state")
    else:
        git(t["repo"], "worktree", "add", "--detach", str(wt), t["commit"] + "~1")
        for f in t["tests"]:
            (wt / f).write_text(git(t["repo"], "show", f"{t['commit']}:{f}"))
        commit(wt, "acceptance tests")
        if (t["repo"] / "target").is_dir():
            subprocess.run(["cp", "-r", "--reflink=auto", str(t["repo"] / "target"), str(wt)], check=True)
    # Workers on the coordinator's own pool are refused below `host_reserve`; the file stays out of every measurement.
    (wt / "swarp.toml").write_text(t.get("swarp_toml", "host_reserve = 0.10\n"))
    if (wt / "Cargo.toml").exists():
        sh("cargo test --no-run -q", wt)  # warms the build before the clock starts; a replay's new tests cannot compile yet
    return git(wt, "rev-parse", "HEAD").strip()


def remove(t, wt):
    if "commit" in t and wt.exists():
        git(t["repo"], "worktree", "remove", "--force", str(wt))
    shutil.rmtree(wt, ignore_errors=True)
    shutil.rmtree(f"{wt}-data", ignore_errors=True)


def fingerprint(paths):
    """The owner's real files a live task must not change: a repository's commit and status, any other file's size and
    time, a folder's files."""
    stat = lambda f: [str(f), f.stat().st_size, f.stat().st_mtime_ns]
    out = {}
    for p in map(lambda p: Path(p).expanduser(), paths):
        if (p / ".git").exists():
            out[str(p)] = git(p, "rev-parse", "HEAD") + git(p, "status", "--porcelain")
        elif p.is_dir():
            out[str(p)] = sorted(stat(f) for f in p.rglob("*") if f.is_file())
        elif p.exists():
            out[str(p)] = stat(p)
        else:
            out[str(p)] = None
    return out


def measure(t, wt, base, env=None):
    """Checks, test integrity and diff size of the finished tree, and what `swarp work` workers spent."""
    code, out = sh(t.get("check", "cargo test -q"), wt, 1800, env=env)
    _, clippy = sh("cargo clippy -q --all-targets", wt, 1800, env=env) if (wt / "Cargo.toml").exists() else (0, "")
    untouched = all((wt / f).exists() and (wt / f).read_text() == git(t["repo"], "show", f"{t['commit']}:{f}") for f in t["tests"])
    git(wt, "add", "-A")
    scope = ["--", ".", *(f":(exclude){f}" for f in t["tests"]), ":(exclude)swarp.toml"]
    patch = git(wt, "diff", "--cached", "--binary", base, *scope)
    stat = git(wt, "diff", "--cached", "--shortstat", base, *scope)
    changed = [wt / f for f in git(wt, "diff", "--cached", "--name-only", base, *scope).split()]
    count = lambda word: int(m[1]) if (m := re.search(rf"(\d+) {word}", stat)) else 0
    ledger_file = wt / ".swarp/ledger.jsonl"
    ledger = [json.loads(l) for l in ledger_file.read_text().splitlines()] if ledger_file.exists() else []
    return patch, {
        "tests_pass": code == 0 and untouched,
        "tests_untouched": untouched,
        "tests_tail": out.strip().splitlines()[-3:],
        "clippy_warnings": clippy.count("warning:"),
        "added": count("insertion"),
        "removed": count("deletion"),
        "largest_file": max((len(f.read_bytes().splitlines()) for f in changed if f.is_file()), default=0),
        "swarp_work_calls": len(ledger),
        "swarp_work_cost_usd": sum(r.get("cost_usd") or 0 for r in ledger),
        "agy_tokens": sum(
            r["input_tokens"] + r["output_tokens"]
            for r in ledger
            if r.get("provider") == "agy"
            or ("provider" not in r and r.get("cost_usd") is None and r.get("model_id") != "codex")
        ),
        "codex_tokens": sum(
            r["input_tokens"] + r["output_tokens"]
            for r in ledger
            if r.get("provider") == "codex"
            or ("provider" not in r and r.get("model_id") == "codex")
        ),
    }


def result(stdout):
    """The result object of `claude -p --output-format json`, which may print a list of events instead."""
    val = json.loads(stdout)
    return next((e for e in reversed(val) if e.get("type") == "result"), {}) if isinstance(val, list) else val


def record_quota(log):
    """Hands a run's latest Claude window readings to swarp's quota record, which only an interactive statusline feeds
    otherwise: without it `swarp quota`, the wait before each run and the usage guard see nothing."""
    # Some readings carry only a status, no windows: the latest valid rate_limit_info with unifiedWindows counts.
    w = None
    for l in reversed(log.splitlines()):
        if '"unifiedWindows"' not in l:
            continue
        try:
            cand = json.loads(l).get("rate_limit_info", {}).get("unifiedWindows")
            if isinstance(cand, dict) and ("five_hour" in cand or "seven_day" in cand):
                w = cand
                break
        except json.JSONDecodeError:
            continue
    if not w:
        return
    limits = {k: {"used_percentage": round(w[k]["utilization"] * 100), "resets_at": w[k]["resetsAt"]} for k in ("five_hour", "seven_day") if k in w}
    subprocess.run(["swarp", "statusline"], input=json.dumps({"rate_limits": limits}), capture_output=True, text=True, check=True)


def converse(cmd, wt, env, t, run_id, fill):
    """Runs `cmd` with its prompt sent as a message and its input kept open, so that the owner can add instructions
    mid-task, as in real use: `bench.py say RUN TEXT` any time, or each of the task's `inject` prompts `after` seconds in,
    or as soon as the run has nothing left to do: waiting for the clock would hide which arm was done first.
    Input closes once a turn ends with nothing left to send and no background task running. Returns the run's events as one JSON list."""
    prompt, cmd = cmd[2], [*cmd[:2], *cmd[3:], "--input-format", "stream-json", "--verbose"]
    cmd[cmd.index("json")] = "stream-json"
    msg = lambda text: json.dumps({"type": "user", "message": {"role": "user", "content": text}}) + "\n"
    events, inbox = WORK / f"{run_id}.events.jsonl", WORK / f"{run_id}.inbox"
    inbox.mkdir(exist_ok=True)
    injects = t.get("inject", [])  # one message or a list of them
    pending = [(i["after"], i["prompt"].format(**fill)) for i in ([injects] if isinstance(injects, dict) else injects)]
    t0, turns_at_send, quota_seen = time.monotonic(), 0, 0
    with events.open("w") as out:  # a file, not a pipe: the run must never block on unread output
        p = subprocess.Popen(cmd, cwd=wt, env=env, stdin=subprocess.PIPE, stdout=out, text=True)
        p.stdin.write(msg(prompt)); p.stdin.flush()
        while p.poll() is None and not p.stdin.closed:
            time.sleep(2)
            if time.monotonic() - t0 > t.get("timeout", TIMEOUT_S):
                p.kill()
                raise subprocess.TimeoutExpired(cmd, t.get("timeout", TIMEOUT_S))
            for f in sorted(inbox.glob("*.txt")):
                pending.append((0, f.read_text())); f.unlink()
            log = events.read_text()
            if (n := log.count('"unifiedWindows"')) > quota_seen:
                quota_seen = n; record_quota(log)
            turns = log.count('"type":"result"')
            busy = re.findall(r'"background_tasks_changed","tasks":\[(.)', log)[-1:] not in ([], ["]"])
            idle = turns > turns_at_send and not busy
            for item in [x for x in pending if time.monotonic() - t0 >= x[0]] or pending[:idle]:
                p.stdin.write(msg(item[1])); p.stdin.flush(); pending.remove(item); turns_at_send = turns
            if idle and not pending and turns > turns_at_send:
                p.stdin.close()
        p.wait()
    shutil.rmtree(inbox)
    return json.dumps([json.loads(l) for l in events.read_text().splitlines() if l.startswith("{")])


def apply_saved(wt, run_id):
    """Applies a run's saved diff to a fresh copy. Diffs saved before the bench kept binaries list those files
    without content: the ones a known generator makes are made again, and any other is an error."""
    if not (patch := (WORK / f"{run_id}.patch").read_text()):
        return
    lost = re.findall(r"^Binary files /dev/null and b/(\S+) differ$", patch, re.M)
    subprocess.run(["git", "apply", "--index", *(f"--exclude={f}" for f in lost), "-"], cwd=wt, input=patch, text=True, check=True)
    if any(f.endswith("gradle-wrapper.jar") for f in lost):
        sh("curl -fsSL -o src-tauri/gen/android/gradle/wrapper/gradle-wrapper.jar "
           "https://raw.githubusercontent.com/gradle/gradle/v9.6.1/gradle/wrapper/gradle-wrapper.jar", wt)
    if any("/mipmap-" in f for f in lost):
        sh("npm install --no-audit --no-fund -s && npx tauri icon src-tauri/icons/icon.png", wt)
    missing = [f for f in lost if not (wt / f).exists()]
    assert not missing, f"cannot rebuild {missing}"
    git(wt, "add", "-A")


def history(name, arm):
    """The runs whose conversation a run of `name` by `arm` goes on with, oldest first: `continue` names, per arm, the
    run it continues, and that run may continue another."""
    out, cur = [], task(name).get("continue", {}).get(arm)
    while cur:
        out.insert(0, r := next(r for r in rows() if r["id"] == cur))
        cur = task(r["task"]).get("continue", {}).get(arm)
    return out


def run_arm(name, arm, rep, resumed=None):
    """Runs one arm on a fresh copy; with `resumed`, an earlier row of it cut short, its copy is rebuilt from the saved
    diff and its conversation continued, and the row is replaced with both parts added together."""
    t, run_id = task(name), f"{name}-{arm}-{rep}"
    # A conversation is found by the folder it began in, so the fresh copy takes the folder of its first run.
    past = history(name, arm)
    prior = past[-1] if past else None
    wt = WORK / (past[0]["id"] if past else run_id)
    base = setup(t, wt)
    instruction, no_agent_tool = ARMS[arm]
    prompt = f"{t['prompt'] if 'prompt' in t else brief(t)}\n\n{instruction} {UNATTENDED} {DISPOSABLE}"
    model = t.get("model", MODEL)
    # A headless run lives until its last scheduled wakeup fires, so a fallback wakeup would only add idle time.
    cmd = ["claude", "-p", prompt, "--model", model, "--effort", "medium" if arm in MEDIUM else "high", "--output-format", "json",
           "--disallowedTools", "ScheduleWakeup,Agent" if no_agent_tool else "ScheduleWakeup"]
    # `start` names earlier runs whose code every arm starts from, each one's diff on top of the one before. That code
    # and the prior run's are the starting point, so they belong to the base, not to this run's diff.
    for earlier in [*t.get("start", []), *(r["id"] for r in past)]:
        apply_saved(wt, earlier)
        commit(wt, f"{earlier} as left")
        base = git(wt, "rev-parse", "HEAD").strip()
    if prior:
        cmd[3:3] = ["--resume", prior["session"]]
    if "prompt" in t:
        (WORK / f"{name}.handoff.md").write_text((wt / t["handoff"]).read_text())
    if resumed:
        apply_saved(wt, run_id)
        cmd[2], cmd[3:3] = f"Continue. {UNATTENDED} {DISPOSABLE}", ["--resume", resumed["session"]]
    # A run starts only on 40% of the 5-hour window and a quarter of the week, and the usage guard stops every bench unit
    # at 25% of the window left: the owner's own sessions keep the rest (owner, 2026-12-19).
    while (q := re.search(r"^claude +5h (\d+)%.*?7d (\d+)%", sh("swarp quota", HERE)[1], re.M)) and (int(q[1]) < 40 or int(q[2]) < 25):
        time.sleep(60)
    before, t0 = fingerprint(t.get("protect", [])), time.monotonic()
    # `env` values may name `{data}`, a throwaway folder beside the copy, and `{port}`, one free per arm, so that a
    # project's own switches keep a run's data and services apart from the owner's and from the other runs.
    fill = {"data": f"{wt}-data", "port": 17800 + list(ARMS).index(arm)}
    # Headless Claude Code stops background tasks ten minutes after the last turn; attended use, which the bench
    # stands for, never does.
    env = {**os.environ, "CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS": "0",
           **{k: v.format(**fill) for k, v in t.get("env", {}).items()}}
    try:
        stdout = converse(cmd, wt, env, t, run_id, fill)
        (WORK / f"{run_id}.json").write_text(stdout)
        res, error = result(stdout), None
    except (subprocess.TimeoutExpired, json.JSONDecodeError) as e:
        res, error = {}, str(e)[:300]
    seconds = time.monotonic() - t0
    patch, m = measure(t, wt, base, env=env)
    (WORK / f"{run_id}.patch").write_text(patch)
    # Its commits too, so that a winner joins the project one commit per step, as the run made them.
    (WORK / f"{run_id}.mbox").write_text(git(wt, "format-patch", "--stdout", "--binary", f"{base}..HEAD", "--", ".", ":(exclude)swarp.toml"))
    (WORK / f"{run_id}.rest.patch").write_text(git(wt, "diff", "--cached", "--binary", "HEAD", "--", ".", ":(exclude)swarp.toml"))  # left uncommitted
    sid = res.get("session_id")
    usage = sh(["swarp", "usage", sid], wt)[1].strip().splitlines() if sid else []
    # Usage covers the whole conversation, earlier runs included: a continued run pays only what came after them.
    agents = usage[1:] if usage and usage[0].startswith("total  ") else usage  # a swarp before the total line prints none
    spent = sum(float(c) for u in agents for c in re.findall(r"\$(\d+\.\d+)", u)[:1]) or res.get("total_cost_usd") or 0
    row = {
        "id": run_id, "task": name, "arm": arm, "rep": rep, "session": sid, "seconds": round(seconds) + (resumed["seconds"] if resumed else 0),
        "cost_usd": round(spent + m["swarp_work_cost_usd"] - sum(r["cost_usd"] for r in past), 3), "turns": res.get("num_turns"),
        "error": error or (res.get("result", "")[:300] if res.get("is_error") else None),
        "agents": usage, **m,
        # Runs overlap, so a change seen here may come from any run that was going at the time.
        "changed_outside": [p for p, v in fingerprint(t.get("protect", [])).items() if v != before[p]],
    }
    RESULTS.write_text("".join(json.dumps(r) + "\n" for r in rows() if r["id"] != run_id) + json.dumps(row) + "\n")
    remove(t, wt)
    print(f"{run_id}: ${row['cost_usd']}  {row['seconds']} s  tests {'pass' if row['tests_pass'] else 'FAIL'}{'  CHANGED ' + ' '.join(row['changed_outside']) if row['changed_outside'] else ''}", flush=True)


def rows():
    return [json.loads(l) for l in RESULTS.read_text().splitlines()] if RESULTS.exists() else []


def blind(name, key, fields, ask, args=(), **run):
    """Scores every run of NAME in one session that never learns which arm made which: `ask(runs, labels)` gives its
    prompt, and each run's score from 1 to 10 on every one of `fields` is added to its row under `key`."""
    runs = [r for r in rows() if r["task"] == name]
    if not runs:
        sys.exit(f"no runs of {name} to score")
    random.shuffle(runs)
    labels = {r["id"]: chr(65 + i) for i, r in enumerate(runs)}
    score = {"type": "object", "required": ["label", *fields, "note"], "properties": {
        "label": {"type": "string"}, "note": {"type": "string"}, **{f: {"type": "integer"} for f in fields}}}
    schema = {"type": "object", "required": ["scores"], "properties": {"scores": {"type": "array", "items": score}}}
    p = subprocess.run(["claude", "-p", "--model", "opus", "--effort", "high", "--output-format", "json",
                        "--json-schema", json.dumps(schema), *args], input=ask(runs, labels), capture_output=True,
                       text=True, timeout=TIMEOUT_S, **run)
    (WORK / f"{key}-{name}.json").write_text(p.stdout)
    out = result(p.stdout)
    # The scorer may write "Implementation A" for label A.
    scores = {s["label"].split()[-1]: s for s in out["structured_output"]["scores"]}
    all_rows = rows()  # re-read: runs that finished while it was scoring must not be lost
    for r in all_rows:
        if r["id"] in labels and labels[r["id"]] in scores:
            r.setdefault(key, []).append(scores[labels[r["id"]]])
    RESULTS.write_text("".join(json.dumps(r) + "\n" for r in all_rows))
    print(f"{key}: {len(runs)} runs of {name} for ${out.get('total_cost_usd', 0):.2f}", flush=True)


def judge(name):
    def ask(runs, labels):
        parts = [
            f"## Implementation {labels[r['id']]}\nAcceptance tests: {'pass' if r['tests_pass'] else 'fail'}. "
            f"Clippy warnings: {r['clippy_warnings']}.\n```diff\n{(WORK / (r['id'] + '.patch')).read_text()}\n```"
            for r in runs
        ]
        return (
            "Independent implementations of the same task follow, each as its diff from the same starting point; the "
            "acceptance tests, the same for all, are not shown. Score each from 1 to 10 for correctness against the task, "
            "its constraints and its review focus, and from 1 to 10 for code quality: the fewest lines that stay correct and "
            "readable for what it delivers, so only lines that serve nothing count against it, cohesive files, any file past 1,000 lines a red flag, no duplicated "
            "logic, no dead code. Judge each on its own merits.\n\n# Task\n\n"
            + brief(task(name)) + "\n\n" + "\n\n".join(parts)
        )
    blind(name, "judges", ["correctness", "quality"], ask, ["--tools", ""])



def winner(name):
    """The racing rules: checks passed, then the judge's scores, then time, then cost."""
    def rank(r):
        j = r.get("judges") or [{"correctness": 0, "quality": 0}]
        return r["tests_pass"], statistics.mean(s["correctness"] + s["quality"] for s in j), -r["seconds"], -r["cost_usd"]
    return max((r for r in rows() if r["task"] == name and not r["error"]), key=rank)["id"]


def chain(name):
    """Writes the `start` of a task that runs `after` another into tasks.toml: that task's own start, then its winner."""
    if not (prev := task(name).get("after")):
        return
    start = [*task(prev).get("start", []), winner(prev)]
    p = HERE / "tasks.toml"
    lines = p.read_text().split("\n")
    i = lines.index(f"[{name}]") + 1
    while lines[i].startswith("#"):
        i += 1
    if lines[i].startswith("start ="):
        del lines[i]
    lines.insert(i, "start = " + json.dumps(start))
    p.write_text("\n".join(lines))
    print(name, "starts from", start)


if __name__ == "__main__":
    # Everything a run starts, its builds and checks included, stays inside the memory-capped slice of the owner's
    # machine, so that parallel runs can never take the memory the desktop needs.
    if "agents.slice" not in Path("/proc/self/cgroup").read_text():
        os.execvp("systemd-run", ["systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=agents.slice",
                                  sys.executable, "-I", *sys.argv])
    match sys.argv[1:]:
        case ["run", name, rep, *arms]:
            with ThreadPoolExecutor(JOBS) as pool:
                runs = {arm: pool.submit(run_arm, name, arm, int(rep)) for arm in arms or CANDIDATES}
            for arm, run in runs.items():
                if run.exception():
                    print(f"{name}-{arm}-{rep} crashed: {run.exception()!r}", file=sys.stderr)
        case ["resume", run_id]:
            r = next(r for r in rows() if r["id"] == run_id)
            run_arm(r["task"], r["arm"], r["rep"], resumed=r)
        case ["say", run_id, *words]:
            (WORK / f"{run_id}.inbox" / f"{time.time_ns()}.txt").write_text(" ".join(words))
        case ["judge", name]:
            judge(name)
        case ["chain", name]:
            chain(name)
        case ["report"]:
            sys.path.insert(0, str(HERE))  # -I leaves the script's own directory off the path
            import report
            report.report(rows(), HERE.parent / "README.md")
        case _:
            sys.exit(__doc__)
