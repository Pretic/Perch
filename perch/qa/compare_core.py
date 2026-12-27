#!/usr/bin/env python3
"""Paired Linux CLI benchmark on temporary synthetic data, no desktop or models.

python3 qa/compare_core.py /path/to/before /path/to/after --output report.json

Use release builds with identical compiler and profile on an otherwise idle host.
A cold start means a new process reopening its own completed index. The kernel's
disk cache is NOT flushed. Wall times include JSON and IPC, plus polling for
asynchronous calls. Results compare total hits and the ordered first page, not
private IDs. No real files, search history, home paths or host IDs are reported.
"""

import argparse
import hashlib
import json
import os
import resource
import select
import statistics
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

NOW = time.perf_counter
LIMIT = 36
QUERIES = {
    "file": ("隐患", "yhpcjl", "计划 03", "本次不应命中任何文件"),
    "keyword": ("技术评审", "AbCd", "项目独有编号009"),
}
POLL_INDEX = 0.02
POLL_QUERY = 0.0005


def make_corpus(base, files, texts):
    files_dir = base / "办公资料"
    for i in range(files):
        folder = files_dir / f"年度资料{i % 32:02d}"
        folder.mkdir(parents=True, exist_ok=True)
        title = "工作计划" if i % 6 else "隐患排查记录"
        path = folder / f"{title}_{i:05d}.txt"
        path.touch()
        os.utime(path, (1700000000 + i,) * 2)
    text_dir = base / "合同"
    text_dir.mkdir()
    for i in range(texts):
        path = text_dir / f"合同_{i:05d}.txt"
        body = f"第{i}组专家会议记录，项目单号 ABCD-123，各科室核对上季度工作计划与预计进度。\n"
        suffix = "技术评审" if i % 5 == 0 else "方案会签"
        path.write_text(body * 90 + f"{suffix}，项目独有编号{i:03d}\n", encoding="utf-8")
        os.utime(path, (1700000000 + i,) * 2)
    return {"file": (files_dir, files), "keyword": (text_dir, texts)}


@contextmanager
def launch(binary, db):
    p = subprocess.Popen([binary, db], stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def call(op, **args):
        p.stdin.write(json.dumps(dict(op=op, **args)).encode() + b"\n")
        p.stdin.flush()
        if not select.select([p.stdout], [], [], 60)[0]:
            raise TimeoutError(op)
        reply = json.loads(p.stdout.readline())
        if "result" not in reply:
            raise RuntimeError(f"{op}: {reply.get('error', 'missing result')}")
        return reply["result"]

    try:
        yield p.pid, call
        p.stdin.close()
        if p.wait(timeout=30):
            raise RuntimeError(f"CLI exit {p.returncode}")
    finally:
        if p.poll() is None:
            p.kill()
            p.wait()
        p.stdin.close()
        p.stdout.close()


def memory(pid):
    values = {}
    for line in (Path("/proc") / str(pid) / "status").read_text().splitlines():
        if line.startswith(("VmHWM:", "VmRSS:")):
            field, amount, unit = line.split()
            if unit != "kB":
                raise ValueError(unit)
            values[field[:-1]] = int(amount)
    return values


def wait_ready(call, count, full=False):
    deadline = NOW() + 180
    while True:
        state = call("status")
        if state["error"] or state["loaded"]:
            raise RuntimeError("Index error or unexpected model load")
        if state["phase"] == "就绪" and state["files"] == count:
            if not full and not state["chunks"]:
                return state
            if full and state["indexed"] == count and state["chunks"]:
                return state
        if NOW() > deadline:
            raise TimeoutError(f"Indexing {state['files']} files, {state['indexed']} indexed")
        time.sleep(POLL_INDEX)


def elapsed(start):
    return (NOW() - start) * 1000


def children_cpu_ms():
    # Only one CLI child is ever active. Read after wait() so time spent
    # descheduled by a busy build host is distinguishable from actual CPU cost.
    used = resource.getrusage(resource.RUSAGE_CHILDREN)
    return (used.ru_utime + used.ru_stime) * 1000


def query(call, mode, q, checks):
    start = NOW()
    popup = mode == "file"
    reply = call("search", mode=mode, q=q, limit=LIMIT, _popup=popup)
    while reply.get("scan") and not reply["finished"]:
        if NOW() - start > 60:
            raise TimeoutError(q)
        time.sleep(POLL_QUERY)
        reply = call("scanResults", scan=reply["scan"], limit=LIMIT, _popup=popup)
    duration = elapsed(start)
    total = reply["total"]
    hits = reply["items"]
    no_hit = q == QUERIES["file"][-1]
    if reply.get("errors") or (total == 0) != no_hit or len(hits) != min(LIMIT, total):
        raise RuntimeError(f"Invalid query outcome for {q}, total {total}, page {len(hits)}")
    # All fixture names are unique. Timestamps are distinct to avoid tie breaks by ID.
    rows = [[item.get(k) for k in ("name", "kind", "source", "pos", "text")] for item in hits]
    digest = hashlib.sha256(json.dumps(rows, ensure_ascii=False).encode()).hexdigest()
    key = f"{mode}/{q}"
    result = {"total": total, "page": len(rows), "sha256": digest}
    if checks.setdefault(key, result) != result:
        raise ValueError(f"Different count, order or content for {key}: {checks[key]} vs {result}")
    return duration


def trial(binary, db, mode, source, count, checks, repeats):
    full = mode == "keyword"
    stats = {}
    cpu = children_cpu_ms()
    with launch(binary, db) as (pid, call):
        wait_ready(call, 0)
        start = NOW()
        call("add", path=str(source))
        state = wait_ready(call, count)
        if full:
            start = NOW()
            call("semantic", path=str(source), enabled=False, full=True)
            state = wait_ready(call, count, full=True)
        stats["index_ms"] = elapsed(start)
        stats["chunks"] = state["chunks"]
        stats["index_hwm_kib"] = memory(pid)["VmHWM"]
    stats["index_process_cpu_ms"] = children_cpu_ms() - cpu
    stats["catalog_bytes"] = sum(f.stat().st_size for f in db.glob("catalog.sqlite3*"))
    if not stats["catalog_bytes"]:
        raise RuntimeError("No catalog on disk")
    queries = QUERIES[mode]
    cpu = children_cpu_ms()
    start = NOW()
    with launch(binary, db) as (pid, call):
        wait_ready(call, count, full=full)
        stats["reopen_ms"] = elapsed(start)
        stats["first_query_ms"] = query(call, mode, queries[0], checks)
        stats["reopen_plus_first_ms"] = stats["reopen_ms"] + stats["first_query_ms"]
        stats["second_query_ms"] = query(call, mode, queries[1], checks)
        samples = {q: [] for q in queries}
        for cycle in range(repeats + 2):
            for q in queries:
                duration = query(call, mode, q, checks)
                if cycle >= 2:
                    samples[q].append(duration)
        rss = memory(pid)
        stats.update(warm_rss_kib=rss["VmRSS"], query_hwm_kib=rss["VmHWM"])
        if call("status")["loaded"]:
            raise RuntimeError("Unexpected model load")
    stats["query_process_cpu_ms"] = children_cpu_ms() - cpu
    return {"metrics": {k: round(v, 4) for k, v in stats.items()},
            "warm_ms": {q: [round(v, 4) for v in values] for q, values in samples.items()}}


def summary(trials):
    median = statistics.median
    values = {k: [t["metrics"][k] for t in trials] for k in trials[0]["metrics"]}
    warm = {}
    for q in trials[0]["warm_ms"]:
        data = sorted(v for t in trials for v in t["warm_ms"][q])
        warm[q] = {"n": len(data), "p50_ms": round(median(data), 4),
                   "p95_ms": data[(95 * len(data) - 1) // 100]}
    return {"median": {k: round(median(v), 4) for k, v in values.items()},
            "range": {k: [min(v), max(v)] for k, v in values.items()},
            "warm": warm}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--files", type=int, default=7898)
    parser.add_argument("--texts", type=int, default=96)
    parser.add_argument("--repeats", type=int, default=25)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if sys.platform != "linux":
        parser.error("Linux CLI and /proc required")
    if min(args.rounds, args.repeats) < 1 or args.files < 100 or args.texts < 10:
        parser.error("Need >=1 round and repeat, >=100 files and >=10 texts")
    builds = {k: getattr(args, k).resolve(strict=True) for k in ("before", "after")}
    checks, trials, totals = {}, [], {}
    for name, binary in builds.items():
        totals[name] = {"bytes": binary.stat().st_size, "sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}
    with tempfile.TemporaryDirectory(prefix="perch-bench-") as tmp:
        root = Path(tmp)
        corpus = make_corpus(root, args.files, args.texts)
        for i in range(args.rounds):
            for name in list(builds)[::(-1 if i % 2 else 1)]:
                print(f"Round {i + 1}/{args.rounds} {name}", file=sys.stderr, flush=True)
                entry = {"round": i + 1, "build": name}
                for mode, (source, count) in corpus.items():
                    db = root / f"{i}-{name}-{mode}"
                    entry[mode] = trial(builds[name], db, mode, source, count, checks, args.repeats)
                trials.append(entry)
    for name in builds:
        for mode in QUERIES:
            totals[name][mode] = summary([t[mode] for t in trials if t["build"] == name])
    report = {"method": {"rounds": args.rounds, "files": args.files, "texts": args.texts,
                         "repeats_per_query_per_round": args.repeats, "warmup_cycles": 2,
                         "page_limit": LIMIT, "index_poll_ms": POLL_INDEX * 1000,
                         "keyword_poll_ms": POLL_QUERY * 1000, "cold": "new process, OS cache retained",
                         "process_cpu_ms": "child user+system, launch through shutdown including warmups",
                         "keyword_index_ms": "from enabling text indexing, after filename indexing"},
              "summary": totals, "stable_total_and_ordered_first_page": checks, "trials": trials}
    content = json.dumps(report, indent=2, ensure_ascii=False) + "\n"
    if args.output:
        args.output.write_text(content, encoding="utf-8")
        print(json.dumps(totals, indent=2, ensure_ascii=False))
    else:
        print(content, end="")


if __name__ == "__main__":
    main()
