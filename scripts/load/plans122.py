#!/usr/bin/env python3
"""Writes the spec 0122 plans (ko-server on the Postgres store) next to this file.

    python3 -I plans122.py                       # plan_w122.json, plan_iv122.json, plan_two122.json
    python3 -I plans122.py sizewrites ALREADY    # plan_sizewrites122.json: 1, 8, 64 writers at the size reached
    python3 -I plans122.py sizediag ALREADY      # plan_sizediag122.json: stack samples at the size reached, 8 and 64 writers
    python3 -I plans122.py sql ALREADY           # plan_sql122.json: only the SQL probes, on the kept database
    python3 -I plans122.py size LABEL ALREADY TO BUDGET_S CONC [last|-] [chat|interview]
                                                 # plan_size122_LABEL.json: one segment of the size session

The binary is a private copy under /var/tmp/ko-load122 (README, "Spec 0122 additions").
A size segment continues the database of the earlier one (`attach` without a server pid: a new server
and a new stub on the same data, `already` records stored); the seed stage grows the workspace to TO
records or stops after BUDGET_S seconds of writing, whichever comes first."""
import json
import os
import sys

BIN = "/var/tmp/ko-load122/ko-server"
out = os.path.dirname(os.path.abspath(__file__))


def sess(label, levels, seed=0, people=64, env=None, **kw):
    s = {"label": label, "server": BIN, "kind": "pgstore", "storage": "postgres", "pg": True, "build": "release",
         "seed": seed, "people": people, "max_rss_mb": 8192, "levels": levels}
    if env:
        s["env"] = env
    s.update(kw)
    return s


def write(name, sessions):
    with open(os.path.join(out, name), "w") as f:
        json.dump({"sessions": sessions}, f, indent=1)


def wlevel(n, secs=20, **kw):
    return {"workload": "write_chat", "clients": n, "secs": secs, "warm": 2, "drain": 900, **kw}


def writes():
    """Spec item 1: 1, 8, 64, 256 writers for 20 s; 64 and 256 for 120 s. A fresh server and database per row."""
    ws = [sess(f"PW{n}", [wlevel(n), {"workload": "snapshot", "deep": True}]) for n in (1, 8, 64, 256)]
    ws += [sess(f"PW{n}L", [wlevel(n, 120), {"workload": "snapshot", "deep": True}]) for n in (64, 256)]
    return ws


def diag():
    """Repeat of the 8, 64 and 256 writer rows with the Postgres sampler (activity, transactions, CPU), and the
    8-writer row once more with 5 gdb stack samples of the server (`profile`)."""
    ds = [sess(f"PX{n}", [wlevel(n)]) for n in (8, 64, 256)]
    ds.append(sess("PX8p", [wlevel(8, profile=5)]))
    return ds


def latency():
    """Not asked by the spec: the same write rows with a model that takes 1 s per call (the harness stub), to see the
    model limiter (`KO_MODEL_MAX_CONCURRENCY`, 8 by default; lanes of spec 0108)."""
    return [sess(f"PL{n}", [wlevel(n, 30, latency=1, drain=1800)]) for n in (8, 64)]


def interviews():
    """Spec item 2: 4, 8, 16 interviewers and 8 uploaders, 20 s."""
    iv = [sess(f"PI{n}", [{"workload": "write_interview", "clients": n, "secs": 20, "warm": 2, "drain": 900}], people=32)
          for n in (4, 8, 16)]
    iv.append(sess("PU8", [{"workload": "write_file", "clients": 8, "secs": 20, "warm": 2, "drain": 900}], people=32))
    return iv


def two_servers():
    """Spec item 5: a second ko-server process on the same database, 64 writers, split over both."""
    ts = []
    for tag, secs in (("PT64", 20), ("PT64L", 120)):
        ts.append(sess(tag, [{"workload": "snapshot"}, {"workload": "second_server", "on": True},
                             wlevel(64, secs, split=True), {"workload": "snapshot", "deep": True},
                             {"workload": "second_server", "on": False}]))
    return ts


def reads(sizes=(8, 64, 256), ask=(8, 64, 256)):
    lv = []
    for wl in ("search", "open", "list_files"):
        for c in sizes:
            lv.append({"workload": wl, "clients": c, "secs": 20, "warm": 5})
    for c in ask:
        lv.append({"workload": "ask", "clients": c, "secs": 20, "warm": 5})
    return lv


# Statements of the `sql` level: the store's own queries (crates/store-pg/src/sql.rs) against the head of
# `main`, with the lineage taken from the `branches` row. `{tenant}` is the tenant id.
B = "WITH b AS (SELECT lin_lines l, lin_max m FROM branches WHERE tenant = '{tenant}'::uuid AND name = 'main') "
VIS = "{a}.line = ANY(b.l) AND {a}.seq <= b.m[array_position(b.l, {a}.line)]"


def vis(a):
    return VIS.format(a=a)


LATEST = ("v.seq = (SELECT w.seq FROM node_versions w WHERE w.tenant = v.tenant AND w.node_id = v.node_id AND "
          + vis("w") + " ORDER BY w.seq DESC LIMIT 1)")


def search_sql(words):
    arr = "ARRAY[" + ",".join(f"'{w}'" for w in words) + "]"
    return ("EXPLAIN (ANALYZE, BUFFERS) " + B + "SELECT v.node_id, (SELECT count(*) FROM unnest(t.tokens) x WHERE x = ANY(" + arr + ")) AS ov "
            "FROM b, node_text t JOIN node_versions v ON v.tenant = t.tenant AND v.node_id = t.node_id AND v.seq = t.seq "
            "WHERE t.tenant = '{tenant}'::uuid AND v.tenant = '{tenant}'::uuid AND t.tokens && " + arr + " AND " + vis("v") + " AND " + LATEST
            + " ORDER BY ov DESC, v.node_id LIMIT 20")


def count_sql(where):
    return (B + "SELECT count(*) FROM b, node_versions v WHERE v.tenant = '{tenant}'::uuid AND NOT v.deleted" + where + " AND "
            + vis("v") + " AND " + LATEST)


def bytype_sql(ty):
    """The store's `nodes_by_type` for a whole type, with the text join and its row decoding left out (the server
    decodes them): rows and bytes of props returned. `Tx::start_at` runs this for `Source` at the start of every write."""
    return (B + "SELECT count(*), coalesce(sum(length(t.props::text)), 0) AS props_bytes FROM b, node_versions v "
            "LEFT JOIN node_text t ON t.tenant = v.tenant AND t.node_id = v.node_id AND t.seq = v.seq "
            "WHERE v.tenant = '{tenant}'::uuid AND v.ty = '" + ty + "' AND NOT v.deleted AND " + vis("v") + " AND " + LATEST)


SQL_LEVEL = {"workload": "sql", "label": "store queries at this size", "statements": [
    {"name": "types", "sql": "SELECT ty, count(*) FROM node_versions WHERE tenant = '{tenant}'::uuid GROUP BY ty ORDER BY 2 DESC LIMIT 12"},
    {"name": "search_selective (one item word)", "sql": search_sql(["widget7"])},
    {"name": "search_broad (marker, recorded, team)", "sql": search_sql(["marker", "recorded", "team"])},
    {"name": "whole type: count of live Claim nodes, newest versions", "sql": count_sql(" AND v.ty = 'Claim'")},
    {"name": "whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes", "sql": bytype_sql("Source")},
    {"name": "whole type with props, Scope (every write and read, `scopes_at`): rows, bytes", "sql": bytype_sql("Scope")},
    {"name": "all nodes (what diff and merge load): count", "sql": count_sql("")},
], "keep": 2600, "timeout": 900}


def size_segment(label, already, to, budget_s, conc, last=False, mode="chat"):
    snap = {"workload": "snapshot", "deep": True}
    levels = []
    if to > already:
        levels += [{"workload": "seed", "to": to, "concurrency": conc, "mode": mode, "every": 500 if to <= 3000 else (2500 if mode == "chat" else 120), "budget_s": budget_s}]
    levels += [snap, SQL_LEVEL, {"workload": "branch_ops", "rounds": 2}] + reads() + [snap,
               {"workload": "mix", "clients": 256, "secs": 60, "warm": 5, "drain": 1800}, snap]
    if last:
        levels += [{"workload": "restart"}, {"workload": "snapshot"},
                   {"workload": "write_chat", "clients": 4, "secs": 12, "warm": 2, "no_wait": True},
                   {"workload": "restart"}, {"workload": "verify", "drain": 1800}, snap]
    s = sess(label, levels, seed=already, seed_concurrency=conc, people=128, seed_drain=7200, keep_data=True)
    if already:
        s["attach"] = {"already": already}
    return s


def size_writes(already):
    """On the kept database: the write rows (1, 8, 64 writers, 20 s) at the size reached."""
    s = sess("S1", [wlevel(1), wlevel(8), wlevel(64), {"workload": "snapshot", "deep": True}], seed=already, people=128,
             seed_concurrency=8, seed_drain=3600, keep_data=True)
    s["attach"] = {"already": already}
    return s


def size_diag(already):
    """On the kept database: stack samples (gdb, `profile`) during search, open, ask and 8 writers at the size reached,
    then 64 writers (spec item 6, which code the time is in)."""
    lv = [{"workload": "search", "clients": 64, "secs": 25, "warm": 5, "profile": 6},
          {"workload": "open", "clients": 64, "secs": 25, "warm": 5, "profile": 4},
          {"workload": "ask", "clients": 8, "secs": 25, "warm": 5, "profile": 6},
          wlevel(8, 25, profile=6), wlevel(64, 20), {"workload": "snapshot", "deep": True}]
    s = sess("S1", lv, seed=already, people=128, seed_concurrency=8, seed_drain=3600, keep_data=True)
    s["attach"] = {"already": already}
    return s


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "sizewrites":
        write("plan_sizewrites122.json", [size_writes(int(sys.argv[2]))])
    elif len(sys.argv) > 1 and sys.argv[1] == "sizediag":
        write("plan_sizediag122.json", [size_diag(int(sys.argv[2]))])
    elif len(sys.argv) > 1 and sys.argv[1] == "sql":  # plans122.py sql ALREADY: the sql level alone on the kept database of session S1
        s = sess("S1", [SQL_LEVEL], seed=int(sys.argv[2]), people=16, keep_data=True)
        s["attach"] = {"already": int(sys.argv[2])}
        write("plan_sql122.json", [s])
    elif len(sys.argv) > 1 and sys.argv[1] == "size":
        label, already, to, budget, conc = sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), float(sys.argv[5]), int(sys.argv[6])
        write(f"plan_size122_{label}.json", [size_segment(label, already, to, budget, conc, last=len(sys.argv) > 7 and sys.argv[7] == "last",
                                                       mode=sys.argv[8] if len(sys.argv) > 8 else "chat")])
    else:
        write("plan_w122.json", writes())
        write("plan_iv122.json", interviews())
        write("plan_diag122.json", diag())
        write("plan_latency122.json", latency())
        write("plan_two122.json", two_servers())
