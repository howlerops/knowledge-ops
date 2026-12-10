#!/usr/bin/env python3
"""Spike 0177 step 3: the time line of each pack refresh from the queue's lease log (`NAME.joblog.csv.gz`, with `not_before` from jobtrig.sql) and the acknowledged saves.

    python3 -I refresh2_181.py DIR NAME [--json]

Per refresh job (times in seconds from the first acknowledged save): enq (enqueued), due (`not_before`), lease (the first lease of the job), done (deleted from the queue), `late` = lease minus due,
`older_passed` (jobs queued before it that it was leased ahead of, from the lease trigger), and what the lane did from due to lease: the jobs leased in that interval by kind, the union of
lease-to-done intervals that overlap it (lane busy share of the interval), the job running at `due` (kind, start, end, length), and the longest such job."""
import csv
import gzip
import json
import os
import sys


def jl(path):
    out = []
    if os.path.exists(path):
        for line in open(path):
            try:
                out.append(json.loads(line))
            except ValueError:
                pass
    return out


def analyze(d, name):
    acks = [a["t"] for a in jl(f"{d}/{name}.jsonl.acks.jsonl") if a.get("t")]
    t0 = min(acks) if acks else 0.0
    ev = []
    for row in csv.reader(gzip.open(f"{d}/{name}.joblog.csv.gz", "rt")):
        e, at, jid, pos, enq, kind, att, older, plen, ref, nb = (row + [""] * 11)[:11]
        ev.append({"e": e, "at": float(at), "id": jid, "kind": kind, "older": int(older) if older else None, "enq": float(enq) if enq else None, "nb": float(nb) if nb else None})
    ev.sort(key=lambda x: x["at"])
    ivs = []
    open_ = {}
    for x in ev:
        if x["e"] == "lease":
            open_[x["id"]] = x
        elif x["id"] in open_:
            s = open_.pop(x["id"])
            ivs.append({"id": x["id"], "kind": s["kind"], "a": s["at"], "b": x["at"], "end": x["e"]})
    jobs = {}
    for x in ev:
        if not x["kind"].startswith("pack_refresh"):
            continue
        j = jobs.setdefault(x["id"], {"enq": x["enq"], "due": x["nb"], "leases": [], "done": None, "older": []})
        if x["e"] == "lease":
            j["leases"].append(x["at"])
            j["older"].append(x["older"])
        elif x["e"] == "done":
            j["done"] = x["at"]
    out = []
    r = lambda v: None if v is None else round(v - t0, 1)  # noqa: E731
    for jid, j in sorted(jobs.items(), key=lambda kv: kv[1]["enq"] or 0):
        if not j["leases"]:
            continue
        due, lease = j["due"], j["leases"][0]
        item = {"enq": r(j["enq"]), "due": r(due), "lease": r(lease), "done": r(j["done"]), "late_s": round(lease - due, 1) if due else None, "after_enq_s": round(lease - j["enq"], 1) if j["enq"] else None,
                "lane_s": round((j["done"] or lease) - lease, 1), "older_passed": j["older"], "leases": len(j["leases"])}
        if due and lease > due:
            inter = [i for i in ivs if i["kind"] and not i["kind"].startswith("pack_refresh") and i["b"] > due and i["a"] < lease]
            cov, end = 0.0, due
            for i in sorted(inter, key=lambda i: i["a"]):
                a, b = max(i["a"], due, end), min(i["b"], lease)
                if b > a:
                    cov += b - a
                    end = b
            by = {}
            for x in ev:
                if x["e"] == "lease" and due <= x["at"] <= lease and not x["kind"].startswith("pack_refresh"):
                    by[x["kind"]] = by.get(x["kind"], 0) + 1
            running = next((i for i in sorted(ivs, key=lambda i: i["a"]) if i["a"] <= due < i["b"] and not i["kind"].startswith("pack_refresh")), None)
            longest = max(inter, key=lambda i: i["b"] - i["a"], default=None)
            item["between"] = {"interval_s": round(lease - due, 1), "lane_busy_share": round(cov / (lease - due), 3) if lease > due else None, "leases_by_kind": by,
                               "running_at_due": ({"kind": running["kind"], "start": r(running["a"]), "end": r(running["b"]), "len_s": round(running["b"] - running["a"], 1)} if running else None),
                               "longest_overlapping": ({"kind": longest["kind"], "start": r(longest["a"]), "len_s": round(longest["b"] - longest["a"], 1)} if longest else None)}
        out.append(item)
    return {"name": name, "t0": t0, "jobs": out}


if __name__ == "__main__":
    a = analyze(sys.argv[1], sys.argv[2])
    if "--json" in sys.argv:
        print(json.dumps(a))
    else:
        for j in a["jobs"]:
            print(j)
