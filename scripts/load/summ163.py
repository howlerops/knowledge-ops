#!/usr/bin/env python3
"""Spike 0163: what the held-backlog rows need beyond acct154.py and table154.py.

    python3 -I summ163.py groups DIR NAME            Remember groups: jobs and people per group, the sizes; Ingest groups: sources per group; time of each kind
    python3 -I summ163.py stub DIR NAME               the stub's time-weighted model calls in flight over the drain (from its /_stats samples, spikes' `hist_s`)
    python3 -I summ163.py first DIR NAME              the first ingest group and the first remember group after the start against the later ones, step by step (per source, per job)
    python3 -I summ163.py head DIR NAME [N]           the first N ingest groups step by step against later groups of the same size (18 to 20 sources)
    python3 -I summ163.py steps DIR NAME [KIND]       each step of KIND (ingest by default) as mean ms a group, with SQL statements and model calls; and the model wall of a group

DIR holds acct-NAME.jsonl (the accounting file of spikes/0163-load/spike_acct.rs) and stub-NAME.txt (the stub's /_stats every 2 s)."""
import collections
import json
import os
import statistics
import sys


def jobs_of(d, name):
    out = []
    for line in open(os.path.join(d, f"acct-{name}.jsonl")):
        line = line.strip()
        if line:
            j = json.loads(line)
            if j["kind"] != "idle":
                out.append(j)
    out.sort(key=lambda j: j["t_end"])
    return out


def window(js):
    return js[0]["t_end"] - js[0]["wall"], js[-1]["t_end"]


def groups(d, name):
    js = jobs_of(d, name)
    t0, t1 = window(js)
    print(f"{name}: {len(js)} jobs (groups), first starts at 0 s, last ends at {(t1 - t0) / 1e6:.1f} s")
    for kind in sorted({j["kind"] for j in js}):
        ks = [j for j in js if j["kind"] == kind]
        src = [j["sources"] for j in ks]
        tot = sum(j["wall"] for j in ks) / 1e6
        print(f"  {kind}: {len(ks)} groups, {sum(src)} items, items a group mean {statistics.mean(src):.1f} (min {min(src)}, max {max(src)}); wall {tot:.1f} s total, {1000 * tot / len(ks):.0f} ms a group, {1000 * tot / sum(src):.1f} ms an item")
        if kind != "ingest" and any(j.get("people") for j in ks):
            ppl = [j.get("people", 0) for j in ks if j["sources"] > 1]
            cnt = collections.Counter(j["sources"] for j in ks)
            print(f"    group sizes: " + ", ".join(f"{k}:{v}" for k, v in sorted(cnt.items())))
            if ppl:
                print(f"    people a group (groups of 2 or more turns): mean {statistics.mean(ppl):.2f}, min {min(ppl)}, max {max(ppl)}")
            solo = [j for j in ks if j["sources"] == 1]
            print(f"    groups of one turn: {len(solo)}")


def stub(d, name):
    js = jobs_of(d, name)
    t0, t1 = window(js)
    t0, t1 = t0 / 1e6, t1 / 1e6
    ss = []
    for line in open(os.path.join(d, f"stub-{name}.txt")):
        try:
            t, body = line.split(" ", 1)
            ss.append((float(t), json.loads(body)))
        except Exception:
            pass
    ss = [s for s in ss if "hist_s" in s[1]]
    if not ss:
        print("no hist_s samples")
        return
    a = min(ss, key=lambda s: abs(s[0] - t0))
    b = min(ss, key=lambda s: abs(s[0] - t1))
    print(f"{name}: stub samples {a[0] - t0:+.1f} s and {b[0] - t1:+.1f} s from the drain's start and end")
    for key, label in (("hist_s", "all kinds"), ("hist_memory_s", "memory (Remember) calls")):
        ha, hb = a[1].get(key, {}), b[1].get(key, {})
        d_ = {int(k): hb.get(k, 0.0) - ha.get(k, 0.0) for k in hb}
        busy = sum(v for k, v in d_.items() if k > 0)
        if busy <= 0:
            print(f"  {label}: none")
            continue
        mean_busy = sum(k * v for k, v in d_.items() if k > 0) / busy
        mean_all = sum(k * v for k, v in d_.items()) / max(sum(d_.values()), 1e-9)
        top = max(k for k, v in d_.items() if v > 0.01)
        print(f"  {label}: time with at least one call in flight {busy:.1f} s of {sum(d_.values()):.1f} s; mean in flight while any {mean_busy:.2f}, over the whole drain {mean_all:.2f}; highest {top}")
        print("    seconds by number in flight: " + ", ".join(f"{k}:{v:.1f}" for k, v in sorted(d_.items()) if v >= 0.05 and k > 0))
    ca, cb = a[1].get("calls", {}), b[1].get("calls", {})
    print("  calls over the drain: " + ", ".join(f"{k} {cb.get(k, 0) - ca.get(k, 0)}" for k in sorted(cb) if cb.get(k, 0) - ca.get(k, 0)))
    print(f"  peak in flight (since the stub's last reset): {b[1].get('peak')}")


def per_item(j):
    return max(j["sources"], 1)


def first(d, name):
    js = jobs_of(d, name)
    for kind in ("ingest", "remember"):
        ks = [j for j in js if j["kind"] == kind]
        if len(ks) < 4:
            continue
        # "warm" = every group from the 4th on that ran at least half the size of the biggest, so a small last group is not the comparison
        big = max(j["sources"] for j in ks)
        warm = [j for j in ks[3:] if j["sources"] >= big / 2]
        f = ks[0]
        print(f"{name} {kind}: first group {f['sources']} items, wall {f['wall'] / 1000:.0f} ms ({f['wall'] / 1000 / per_item(f):.1f} ms an item); second {ks[1]['sources']} items {ks[1]['wall'] / 1000:.0f} ms; third {ks[2]['sources']} items {ks[2]['wall'] / 1000:.0f} ms; "
              f"warm groups (n={len(warm)}): {statistics.mean(j['wall'] for j in warm) / 1000:.0f} ms, {statistics.mean(j['wall'] / per_item(j) for j in warm) / 1000:.1f} ms an item (sd of the per-item time {statistics.pstdev([j['wall'] / per_item(j) for j in warm]) / 1000:.1f})")
        names = [s["name"] for s in f["steps"]]
        print("  step: first group ms (ms an item) | warm mean ms an item | SQL statements first / warm a group | SQL ms first / warm a group")
        for n in names:
            def pick(j):
                for s in j["steps"]:
                    if s["name"] == n:
                        return s
                return None
            fs = pick(f)
            ws = [pick(j) for j in warm]
            ws = [(s, j) for s, j in zip(ws, warm) if s]
            if not ws:
                continue
            fi = fs["wall"] / 1000
            wi = statistics.mean(s["wall"] / per_item(j) for s, j in ws) / 1000
            fsql, wsql = fs["n"]["sql"], statistics.mean(s["n"]["sql"] for s, _ in ws)
            fsm, wsm = fs["parts"]["sql"] / 1000, statistics.mean(s["parts"]["sql"] for s, _ in ws) / 1000
            print(f"  {n}: {fi:.0f} ({fi / per_item(f):.1f} an item) | {wi:.1f} | {fsql} / {wsql:.0f} | {fsm:.0f} / {wsm:.0f}")


def head(d, name, n=6):
    """The first n ingest groups after the start, step by step, against the later groups of 18 to 20 sources (the same size)."""
    n = int(n)
    js = [j for j in jobs_of(d, name) if j["kind"] == "ingest"]
    big = [j for j in js[n:] if 18 <= j["sources"] <= 20]
    def st(j, name_, field):
        for s in j["steps"]:
            if s["name"] == name_:
                return s["wall"] / 1000 if field == "wall" else (s["parts"]["sql"] / 1000 if field == "sql" else s["n"]["sql"])
        return 0.0
    print(f"{name}: first {n} ingest groups (sources; group ms | detect ms, its SQL ms, its statements | packs ms, SQL ms, statements | extract ms)")
    for i, j in enumerate(js[:n]):
        print(f"  group {i + 1}: {j['sources']} sources; {j['wall'] / 1000:.0f} | {st(j, 'detect', 'wall'):.0f}, {st(j, 'detect', 'sql'):.0f}, {st(j, 'detect', 'n')} | {st(j, 'packs', 'wall'):.0f}, {st(j, 'packs', 'sql'):.0f}, {st(j, 'packs', 'n')} | {st(j, 'extract', 'wall'):.0f}")
    if big:
        m = lambda f: statistics.mean(f(j) for j in big)  # noqa: E731
        print(f"  later groups of 18 to 20 sources (n={len(big)}): {m(lambda j: j['sources']):.1f} sources; {m(lambda j: j['wall'] / 1000):.0f} | {m(lambda j: st(j, 'detect', 'wall')):.0f}, {m(lambda j: st(j, 'detect', 'sql')):.0f}, {m(lambda j: st(j, 'detect', 'n')):.0f} | {m(lambda j: st(j, 'packs', 'wall')):.0f}, {m(lambda j: st(j, 'packs', 'sql')):.0f}, {m(lambda j: st(j, 'packs', 'n')):.0f} | {m(lambda j: st(j, 'extract', 'wall')):.0f}")


def steps(d, name, kind="ingest"):
    js = [j for j in jobs_of(d, name) if j["kind"] == kind]
    n = len(js)
    wall = statistics.mean(j["wall"] for j in js) / 1000
    print(f"{name} {kind}: {n} groups, mean wall {wall:.0f} ms, total {sum(j['wall'] for j in js) / 1e6:.1f} s")
    acc = collections.defaultdict(lambda: collections.Counter())
    for j in js:
        for s in j["steps"]:
            a = acc[s["name"]]
            a["k"] += 1
            a["wall"] += s["wall"]
            for c in ("sql", "model", "commit", "limiter", "queue", "index", "vault", "write"):
                a["p_" + c] += s["parts"][c]
                a["n_" + c] += s["n"][c]
            a["other"] += s["other"]
    print("  step | per group | wall ms | SQL ms (stmts) | model ms (calls) | commit ms (n) | limiter ms | other ms")
    for k, a in acc.items():
        print(f"  {k} | {a['k'] / n:.2f} | {a['wall'] / n / 1000:.1f} | {a['p_sql'] / n / 1000:.1f} ({a['n_sql'] / n:.0f}) | {a['p_model'] / n / 1000:.1f} ({a['n_model'] / n:.1f}) | {a['p_commit'] / n / 1000:.1f} ({a['n_commit'] / n:.1f}) | {a['p_limiter'] / n / 1000:.1f} | {a['other'] / n / 1000:.1f}")
    lim = statistics.mean(j["parts"]["limiter"] for j in js) / 1000
    mod = statistics.mean(j["parts"]["model"] for j in js) / 1000
    raw = statistics.mean(j["sum"]["model"] for j in js) / 1000
    calls = statistics.mean(j["n"]["model"] for j in js)
    print(f"  model wall (not overlapped with SQL) {mod:.0f} ms a group; raw model time {raw:.0f} ms in {calls:.1f} calls ({raw / max(calls, 1e-9):.0f} ms each); limiter wait {lim:.1f} ms a group (raw sum {statistics.mean(j['sum']['limiter'] for j in js) / 1000:.1f} ms)")


if __name__ == "__main__":
    cmd, d, name = sys.argv[1:4]
    {"groups": groups, "stub": stub, "first": first, "steps": steps, "head": head}[cmd](d, name, *sys.argv[4:])
