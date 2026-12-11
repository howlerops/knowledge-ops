#!/usr/bin/env python3
"""Spec 0200: markdown tables of the measured numbers, from the rows kept in /var/tmp/ko-load200/res (run summ200.summarize first).

    python3 -I table200.py            # every stage found
Prints only numbers read from the row files; a cell is "-" when the row has no such measure.
"""
import gzip
import json
import os
import re
import sys

R = os.environ.get("KO_LOAD_RES", "/var/tmp/ko-load200/res")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))


def levels(name):
    out = []
    p = f"{R}/{name}.jsonl"
    if not os.path.exists(p):
        return out
    for line in open(p):
        try:
            d = json.loads(line)
        except ValueError:
            continue
        if d.get("event") == "level":
            out.append(d)
    return out


def events(name, ev):
    p = f"{R}/{name}.jsonl"
    r = []
    if os.path.exists(p):
        for line in open(p):
            try:
                d = json.loads(line)
            except ValueError:
                continue
            if d.get("event") == ev:
                r.append(d)
    return r


def ms(x):
    return "-" if x is None else f"{x * 1000:.0f}"


def read_cells(levs):
    """workload, clients -> 'p50 / p95 / max ms (n)' for the first level of that workload and client count."""
    rows = {}
    for l in levs:
        wk, c = l.get("workload"), l.get("clients")
        if wk in ("search", "open", "list_files") and (wk, c) not in rows and l.get("secs", 0) <= 60:
            op = l.get("ops", {}).get(wk)
            mx = l.get("ops_max", {}).get(wk)
            rows[(wk, c)] = None if not op else (op["p50"], op["p95"], mx, op["ok"])
    return rows


def cell(t):
    if t is None:
        return "no request finished"
    return f"{ms(t[0])} / {ms(t[1])} / {ms(t[2])} ({t[3]})"


def fs_times(name):
    p = f"{R}/{name}.fs.log"
    if not os.path.exists(p):
        return []
    v = []
    for line in open(p):
        f = line.split()
        if len(f) >= 2:
            try:
                v.append(float(f[1]))
            except ValueError:
                pass
    return v


def pct(v, q):
    if not v:
        return None
    s = sorted(v)
    return s[min(len(s) - 1, int(round(q * (len(s) - 1))))]


def under_load(name):
    """search/open/list_files at the paced save level: p50 / p95 ms."""
    out = {}
    for l in levels(name):
        if l.get("workload") == "save_and_ask":
            for k in ("search", "open", "list_files", "capture_save"):
                op = l.get("ops", {}).get(k)
                if op:
                    out[k] = (op["p50"], op["p95"])
    return out


def rate_row(name):
    p = f"{R}/{name}.summ.json"
    if not os.path.exists(p):
        return None
    d = json.load(open(p))
    r = d.get("rate") or {}
    lag = r.get("claims_lag") or {}
    lane = r.get("lane") or {}
    rl = r.get("refresh_lane") or {}
    cpu = d.get("cpu") or {}
    ul = under_load(name)
    return {
        "row": name, "offered": None, "acked": r.get("saves_per_s"), "n": lag.get("n"),
        "p50": lag.get("p50"), "p95": lag.get("p95"), "max": lag.get("max"), "over60": lag.get("over60"),
        "backlog": (r.get("queue_at_load_end") or {}).get("queued"),
        "lane_ms": lane.get("total_lane_ms_a_save"), "extract": ((lane.get("holds") or {}).get("ingest extract") or {}).get("ms_a_save"),
        "settle": ((lane.get("holds") or {}).get("ingest settle") or {}).get("ms_a_save"), "group": lane.get("avg_group_size"),
        "refresh_share": rl.get("share_pct"), "lane_busy": r.get("lane_busy_pct"), "rss_max": cpu.get("rss_max_mb"),
        "save_p50": (r.get("save_p50_p95") or [None, None])[0], "save_p95": (r.get("save_p50_p95") or [None, None])[1],
        "missing": (r.get("verify") or {}).get("missing"), "leaks": (r.get("verify") or {}).get("leaks"),
        "ul": ul,
    }


def fmt(x, nd=1):
    return "-" if x is None else (f"{x:.{nd}f}" if isinstance(x, float) else str(x))


def sizes(name):
    p = f"{R}/{name}.txt"
    if not os.path.exists(p):
        return None
    d = {"rels": {}}
    for line in open(p):
        f = line.split()
        if f[:1] == ["db_bytes"]:
            d["db"] = int(f[1])
        elif f[:1] == ["wal_bytes"]:
            d["wal"] = int(f[1])
        elif f[:1] == ["free_bytes"]:
            d["free"] = int(f[1])
        elif f[:1] == ["rel"]:
            d["rels"][f[1]] = (f[2], int(f[3]), int(f[4]))
    return d


def stage_rows(rd):
    import glob
    names = [os.path.basename(f)[:-len(".summ.json")] for f in glob.glob(f"{R}/{rd}_r*.summ.json") if "acks" not in f]
    return sorted(names, key=lambda n: float(re.search(r"_r([0-9.]+)$", n).group(1)))


def main():
    stages = [("30k", "s30_reads", ["s30_r2", "s30_r5", "s30_r10", "s30_r25"], "s30_start", "s30_sizes"),
              ("100k", "s100_stage", stage_rows("s100_stage"), None, "s100_sizes"),
              ("250k", "s250_stage", stage_rows("s250_stage"), None, "s250_sizes"),
              ("500k", "s500_stage", stage_rows("s500_stage"), None, "s500_sizes")]
    print("## Reads, p50 / p95 / max ms (requests), no saves running\n")
    print("| Stage | search 1 client | search 8 clients | open 1 | open 8 | Files list 1 | Files list 8 | Files content search, s (p50 / p95 / max, n) |")
    print("|---|---|---|---|---|---|---|---|")
    for st, rd, _, _, _ in stages:
        levs = levels(rd)
        if not levs:
            continue
        c = read_cells(levs)
        fs = fs_times(rd)
        fl = [l for l in levs if l.get("workload") == "files_search_few"]
        if not fs and fl:
            op = fl[0].get("ops", {}).get("files_search_few")
            fsc = "-" if not op else f"{op['p50']:.2f} / {op['p95']:.2f} / {fl[0]['ops_max'].get('files_search_few', 0):.2f} ({op['ok']})"
        else:
            fsc = "-" if not fs else f"{pct(fs, .5):.2f} / {pct(fs, .95):.2f} / {max(fs):.2f} ({len(fs)})"
        print(f"| {st} | " + " | ".join(cell(c.get((wk, n))) for wk in ("search", "open", "list_files") for n in (1, 8)) + f" | {fsc} |")
    print("\n## First search after a start (the warm-up level: one client, searches in a row), the text index rebuilds under the first request\n")
    print("| Stage | level seconds | requests finished | p50 / p95 / max ms |")
    print("|---|---|---|---|")
    for st, rd, _, _, _ in stages:
        for l in levels(rd):
            if l.get("workload") == "search" and l.get("secs", 0) > 60:
                op = l.get("ops", {}).get("search")
                print(f"| {st} | {l['secs']:.0f} | {op['ok'] if op else 0} | " + (f"{ms(op['p50'])} / {ms(op['p95'])} / {ms(l.get('ops_max', {}).get('search'))}" if op else "-") + " |")
    print("\n## Saves: save to stored (claims), by offered rate\n")
    print("| Stage | row | acked saves/s | claims stored p50 / p95 / max s | over 60 s % | backlog at end of load | lane ms a save (extract + settle) | group size | pack refresh share of lane % | server RSS max MB | save ack p50 / p95 ms | missing / leaks |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|")
    for st, _, rows, _, _ in stages:
        for n in rows or []:
            r = rate_row(n)
            if not r:
                continue
            print(f"| {st} | {n} | {fmt(r['acked'], 2)} | {fmt(r['p50'])} / {fmt(r['p95'])} / {fmt(r['max'])} | {fmt(r['over60'])} | {fmt(r['backlog'])} | {fmt(r['lane_ms'])} ({fmt(r['extract'])} + {fmt(r['settle'])}) | {fmt(r['group'])} | {fmt(r['refresh_share'])} | {fmt(r['rss_max'], 0)} | {ms(r['save_p50'])} / {ms(r['save_p95'])} | {r['missing']} / {r['leaks']} |")
    print("\n## Reads beside the saves, p50 / p95 ms\n")
    print("| row | search | open | Files list |")
    print("|---|---|---|---|")
    for st, _, rows, _, _ in stages:
        for n in rows or []:
            r = rate_row(n)
            if r:
                u = r["ul"]
                print(f"| {n} | " + " | ".join(f"{ms(u[k][0])} / {ms(u[k][1])}" if k in u else "-" for k in ("search", "open", "list_files")) + " |")
    print("\n## Sizes\n")
    print("| Stage | database MB | node_text partition (heap + indexes) MB | commits MB | node_versions MB | edge_versions MB | node_text GIN indexes MB (tokens / props / typed) |")
    print("|---|---|---|---|---|---|---|")
    for st, _, _, _, sz in stages:
        d = sizes(sz)
        if not d:
            continue
        rl = d["rels"]

        def tot(prefix):
            for k, v in rl.items():
                if k == prefix:
                    return v[2] / 1e6
            return None
        nt = next((k for k in rl if k.startswith("node_text_") and "_idx" not in k and "pkey" not in k), None)
        gin = [rl.get(f"{nt}_{x}_idx") for x in ("tokens", "props", "jsonb_set")] if nt else []
        print(f"| {st} | {d['db'] / 1e6:.0f} | {fmt(tot(nt) if nt else None, 0)} | {fmt(tot('commits'), 0)} | {fmt(tot('node_versions'), 0)} | {fmt(tot('edge_versions'), 0)} | " + " / ".join(fmt(g[2] / 1e6, 0) if g else "-" for g in gin) + " |")
    print("\n## Start-up (cold start, text index), from the stage row's t0 to the harness's first answer\n")
    print("| Stage | row | start to healthy s |")
    print("|---|---|---|")
    for st, rd, _, _, _ in stages:
        t0p = f"{R}/{rd}.t0"
        ev = events(rd, "start")
        if os.path.exists(t0p) and ev:
            import datetime
            t0 = float(open(t0p).read())
            hh, mm, ss = [int(x) for x in ev[0]["t"].split(":")]
            d0 = datetime.datetime.fromtimestamp(t0, datetime.timezone.utc).replace(tzinfo=None)
            e = d0.replace(hour=hh, minute=mm, second=ss, microsecond=0)
            print(f"| {st} | {rd} | {(e - d0).total_seconds():.0f} |")


if __name__ == "__main__":
    main()
