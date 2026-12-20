"""Checks report.py on made-up rows and a temporary README: python3 bench/test_report.py"""
import contextlib, io, sys, tempfile
from pathlib import Path

import report

assert "bench" not in sys.modules, "report.py must never import bench.py"


def row(task, arm, seconds, cost, model="claude-x-1", passed=True, score=8):
    return {"task": task, "arm": arm, "seconds": seconds, "cost_usd": cost, "tests_pass": passed, "added": 10,
            "judges": [{"correctness": score, "quality": score - 1, "note": ""}],
            "agents": ["agent  model  effort  cost", f"coordinator  {model}  high  $0.71"]}


rows = [row(t, "tuned", 100, 1.0) for t in "ab" for _ in range(2)]
rows += [row(t, "fork", 50, 2.0, score=9) for t in "ab" for _ in range(2)]
rows += [row("a", "fork-speed", 25, 4.0, passed=False), row("a", "fork-speed", 25, 4.0)]
# Runs without a solo run of the same task and model count nowhere.
rows += [row("a", "fork", 1, 1.0, model="claude-y-2"), row("c", "fork", 1, 1.0)]

with tempfile.TemporaryDirectory() as tmp:
    readme = Path(tmp) / "README.md"
    readme.write_text(f"intro\n{report.START}\nstale\n{report.END}\noutro\n")
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        report.report(rows, readme)
    efficient, fast = report.global_table(rows).splitlines()[2:]
    assert efficient == "| efficient | 0.50 [0.50, 0.50] | 2.00 [2.00, 2.00] | 100% / 100% | 9.0 / 8.0 | 8.0 / 7.0 | 2 | 8 |", efficient
    assert fast == "| fast | 0.25 [0.25, 0.25] | 4.00 [4.00, 4.00] | 50% / 100% | 8.0 / 8.0 | 7.0 / 7.0 | 1 | 4 |", fast
    slow = rows + [row("d", "tuned", 100, 1.0), row("d", "fork", 200, 2.0)]
    assert "| efficient | 0.79 [0.50, 2.00] |" in report.global_table(slow), "cases that differ must widen the range"
    assert out.getvalue().rstrip().endswith(fast), "the report must end with the global table"
    assert readme.read_text() == f"intro\n{report.START}\n{report.global_table(rows)}\n{report.END}\noutro\n"

    readme.write_text("no markers\n")
    with contextlib.redirect_stdout(io.StringIO()):
        try:
            report.report(rows, readme)
            raise AssertionError("a README without markers must fail")
        except SystemExit as e:
            assert "markers" in str(e)
print("ok")
