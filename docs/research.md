# Empirical Study: When Does Multi-Agent Coding Beat a Tuned Single Agent?

Most multi-agent coding tools ship with anecdotes or toy benchmarks. `swarp` was developed alongside a strict benchmark harness ([`bench/bench.py`](../bench/bench.py), [`bench/report.py`](../bench/report.py)) and **123 recorded runs across 38 real tasks** ([`bench/results.jsonl`](../bench/results.jsonl)) to answer a concrete engineering question:

> Under identical repository rules and checks, when does orchestrating multiple coding agents beat a single well-prompted agent (`tuned` solo) on **wall time**, **host quota / dollar cost**, **test pass rate**, and **blind code quality**?

## Methodology

- **Strong solo baseline (`tuned`)**: Solo was not a naive prompt. It received the exact same discipline given to `swarp`—minimal surgical diffs, bounded command output, targeted checks while iterating, and one full suite run at the end.
- **Real repository tasks**: Multi-file feature specs (350 to 2,300+ lines changed, TypeScript/Svelte, Cloudflare Durable Objects, Playwright e2e suites, Rust crates), run from identical starting commits in isolated disposable copies (`cp --reflink=auto`, remotes stripped).
- **Anti-contamination controls**:
  - One arm at a time on the same machine (`JOBS = 1`), gated on low CPU load (`< 4.0`) and free RAM (`>= 4 GiB`) so parallel builds/browsers never contend.
  - Automated quota guard stops any run if the host 5-hour quota drops to `<= 25%`; rate-limited or error-tainted rows are discarded and never included in comparisons.
  - Ground-truth `check` commands run in an isolated verification step after the agent exits, checking `tests_untouched` and `changed_outside`.
- **Blind side-by-side judging**: A separate Opus judge scores all arms of a task simultaneously with randomized labels (`A`, `B`, `C`, ...) on **correctness (/10)** and **code quality (/10)** without knowing which arm produced which diff.
- **Bootstrap confidence intervals**: `bench/report.py` pools time and cost ratios via geometric mean across tasks with 2,000 bootstrap draws.

---

## Four Core Findings

### 1. Same-subscription subagent forks lose badly on cost (`1.3×–5.2×`)

Early iterations (`fork`, `fork-speed`, `queue`, `v2`) delegated pieces to forked subagents within the same Claude subscription.

- On older frontier models (5-task Fable 5.2 series), `fork-speed` traded **+27% quota (`1.27×`)** for **-25% wall time (`0.75×`)**.
- On faster modern Sonnet 5.6 runs (`app-a-i18n`, `app-a-backend`), same-pool forks lost on **both** axes:
  - `app-a-i18n` (`v2` vs `solo`): `39.5 min` vs `33.2 min` (**`1.19×` slower**), **`$7.11` vs `$3.97` (`1.79×` cost)**.
  - `app-a-backend` (`queue` vs `solo`): `37.1 min` vs `22.1 min` (**`1.68×` slower**), **`$6.70` vs `$1.28` (`5.23×` cost)**.

**Root cause (transcript forensics):** Inspecting 64 local Claude Code fork session logs showed **56 / 64 (88%) missed the parent conversation's KV cache on turn 1**, incurring `50k–248k` cold cache-write tokens per helper. Combined with coordinator overhead and `swarp landed` dumping raw diffs into the coordinator's cache, same-pool parallelism destroyed cost efficiency.

### 2. Amdahl's law caps wall-time speedup on real repositories

Even when parallel coding cuts implementation time dramatically—on `app-a-i18n` (~2,100 lines), coding dropped from **15.1 min solo to 10.7 min**, and on `app-a-backend` (~450 lines), all 4 pieces coded in **~2 minutes**—real-world delivery time is dominated by **sequential verification** (typechecking, production builds, server integration tests, and single-worker Playwright e2e suites taking 5–10 minutes).

Parallelizing only the 30–40% coding phase cannot produce a 2–3× end-to-end speedup unless tests themselves can be sharded.

### 3. Cross-subscription offloading beats solo on large parallelizable tasks

Replacing same-pool forks with board-native external workers (`swarp run` backed by isolated Antigravity/Gemini workers) flipped the economics:

- **Zero host quota for worker pieces**: 10 / 10 external pieces across `app-a-i18n` and `app-a-backend` passed on the first try in `28–97 s` each, consuming `$0` of Claude quota.
- **Hybrid overlap**: The coordinator kept the 1–2 most intricate pieces (delicate logic/parsers/e2e specs) and coded them in parallel while `swarp run` drained the self-contained UI/data/module pieces.
- **Compact landing & surgical audit**: Replacing full raw diffs in `swarp landed` with `(+ins -del, N lines)` summaries cut coordinator context bloat, while a 1-turn post-land audit eliminated cross-piece duplication and unnecessary refactors.

### 4. Coordination failure modes matter more than raw model speed

Dissecting `v4 → v7` event traces uncovered four concrete failure modes that initially cost 15–30 minutes per run—and fixed each structurally in Rust and the skill:

| Iteration | Bottleneck observed in traces | Structural fix introduced | Measured impact |
|---|---|---|---|
| `v2 → v3` | 88% KV-cache miss on forks; flaky external model stalled 902 s | Board-native `swarp work --agent`, `guard` write scope, ranked router with immediate `0% ok` demotion, `300 s` board timeout | Eliminated fork cache misses and hung models |
| `v3 → v4` | `swarp landed` dumped ~35k tokens of raw diff into coordinator context | Compact `(+ins -del, N lines)` stats default in `swarp landed` | Cut coordinator context growth; `8/10 corr, 7.7/10 qual` on `app-a-demo` |
| `v4 → v5` | Coordinator spent 11 turns / 5.5 min before dispatching; wrote throwaway check scripts | Added parallel `swarp run` command; banned throwaway scripts | Cut `app-a-demo` cost to **`$0.79` (-25% vs solo)** |
| `v5 → v6` | Coordinator sat idle while workers ran slow e2e; multithreaded `setup_agy` file-rename race | Overlap `coord` piece with background `swarp run`; serialized `setup_agy` with atomic temp suffixes | `app-a-demo` dropped to `8.7 min` (`8/10 corr`, `+1` vs solo); `app-a-i18n` coded in `10.7 min` |
| `v6 → v7` | Chained `check ; playwright` hung 10.1 min on broken build; blind `sleep 240/540` wasted 8.3 min; 14-file worker dumps hurt quality (`6/5`) | Added `swarp landed --all` (zero `sleep`), capped `swarp run` threads to `AGY_SLOTS`, surgical worker craft prompt, 3-stage verification (`static && targeted → full once foreground`) | `app-a-i18n` dropped **57.1 min → 32.3 min (-44%)**, quality jumped **`6/5 → 7/7`**, beating solo on all 4 axes |

---

## Full Sonnet 5.6 Iteration Results

All runs below used the same coordinator model (`claude-sonnet-5-6`, `high` effort), same machine, and blind Opus judging ([`bench/results.jsonl`](../bench/results.jsonl)):

### `app-a-i18n` (~2,100 lines added: full mobile app i18n + bilingual interactive demo + e2e)

| Arm | Strategy | Wall time | Claude cost | Claude 5h quota | Tests | Blind corr /10 | Blind qual /10 | Max file (≤300) |
|---|---|---:|---:|---:|:---:|---:|---:|---:|
| `tuned` | Solo | 33.2 min | $3.97 | -15% | pass | 6.3 *(5)* | 6.7 *(6)* | 343 |
| `v2` | Same-pool forks | 39.5 min | $7.11 | -32% | pass | 7.3 | 6.3 | 286 |
| `v6` | Cross-pool (pre-fix) | 57.1 min | $3.20 | -13% | pass | 6.0 | 5.5 | 283 |
| **`v7`** | **Cross-pool (`swarp run`)** | **32.3 min (-3%)** | **$3.20 (-19%)** | **-11% (-27%)** | **pass** | **7.0 *(7)*** | **7.0 *(7)*** | **281** |

*(Parenthesized scores show the direct side-by-side judgment containing both `tuned` and `v7`.)*

### `app-a-backend` (~450 lines added: Durable Object SQLite rate limiter + SSE provider + parser)

| Arm | Strategy | Wall time | Claude cost | Tests | Blind corr /10 | Blind qual /10 | External pieces |
|---|---|---:|---:|:---:|---:|---:|:---:|
| `tuned` | Solo | 22.1 min | $1.28 | pass | 7.0 | 8.0 | — |
| `queue` | Same-pool queue | 37.1 min | $6.70 | pass | 8.5 | 7.0 | 0 |
| **`v7`** | **Cross-pool (`swarp run`)** | **21.1 min (-4%)** | **$1.53** | **pass** | **8.0 (+1)** | **7.0** | **3 / 3 ok (28–41 s)** |

### `app-a-demo` (fast iteration slice, ~500 lines added, targeted 35 s check)

| Arm | Wall time | Claude cost | Tests | Blind corr /10 | Blind qual /10 |
|---|---:|---:|:---:|---:|---:|
| `tuned` (solo) | 8.3 min | $1.05 | pass | 7.0 | 7.0 |
| `v4` | 12.0 min | $1.57 | pass | 8.0 | 7.7 |
| `v5` | 11.4 min | $0.79 | pass | 6.5 | 6.0 |
| `v6` | 8.7 min | $1.12 | pass | 8.0 | 7.0 |

---

## Honest Conclusion: When to Use `swarp` (and When Not To)

- **Skip `swarp` on small/medium changes (< ~800 lines)** or when running on a single subscription: a well-prompted single agent (`tuned`) is cheaper and just as fast because coordinator overhead dominates.
- **Use `swarp` on large, decomposable tasks (> ~1,000 lines) or when stretching a rate-limited subscription across providers**: offloading self-contained pieces to isolated external workers cuts host quota by ~20–27%, stays at or below solo wall time, respects file-size limits, and improves blind correctness (`+0.9` average).
