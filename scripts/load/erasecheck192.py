#!/usr/bin/env python3
"""Spec 0192 step 4 (the erasure row): after a row in which `POST /v1/people/{id}/erase` was sent while saves and a pack refresh ran (loadgen `erase_driver`, KO_LOAD_ERASE_AT), read the
harness database as the row left it and check that the erased person's text is gone.

    python3 -I erasecheck192.py DBNAME ROW.jsonl

`tokens_before` (the level record's `erase`) are the markers of the saves the person had acknowledged when the call was sent. Reported, counts only (no statement text is printed):
 - claim_versions: node_text versions of Claim nodes that still carry one of those markers in their text, split by whether the node's latest version is still carrying it;
 - text_hits_by_type: every node_text row (any version, any type) whose properties still contain a marker, by node type (a purge that finished leaves none);
 - cited_by_latest_packs: latest Pack versions that cite a Claim node which ever carried one of the markers;
 - pack_versions_citing_after_erase: Pack versions written after the erasure commit that cite such a claim;
 - claims_created_after_erase: Claim versions with a marker first written after the erase request (an ingest job of the erased person's source that ran after the erasure);
 - purge: erasure commits (message contains `erase`), the redacted flag of commits, and the PurgeErased / Settle jobs of the lease log (leased, done)."""
import json
import re
import subprocess
import sys

PG = ["psql", "-h", "127.0.0.1", "-p", "55432", "-U", "ko", "-Atq", "-F", "|"]


def q(db, sql):
    r = subprocess.run(PG + ["-d", db, "-c", sql], capture_output=True, text=True)
    if r.returncode:
        return [["ERR", r.stderr[:300]]]
    return [l.split("|") for l in r.stdout.splitlines() if l]


def main(db, rowfile):
    lv = None
    for l in open(rowfile):
        d = json.loads(l)
        if d.get("event") == "level":
            lv = d
    e = (lv or {}).get("erase") or {}
    toks = e.get("tokens_before") or []
    out = {"erase_call": {k: e.get(k) for k in ("mode", "status", "secs", "attempts", "statuses", "n_tokens_before", "resp", "t_epoch")}}
    if e.get("mode") == "source":
        return source_mode(db, e, out)
    if not toks:
        out["error"] = "no tokens"
        print(json.dumps(out))
        return
    for t in toks:
        assert re.fullmatch(r"[A-Za-z0-9]+", t), t
    rx = "Marker (" + "|".join(toks) + ") "
    out["claim_versions"] = q(db, f"select count(*), count(distinct node_id) from node_text where ty='Claim' and props::text ~ '{rx}'")[0]
    out["claim_versions_latest_still_carrying"] = q(db, f"""select count(*) from (select distinct on (node_id) node_id, props::text p from node_text where ty='Claim' and node_id in
        (select node_id from node_text where ty='Claim' and props::text ~ '{rx}') order by node_id, seq desc) t where p ~ '{rx}'""")[0][0]
    out["text_hits_by_type"] = {r[0]: int(r[1]) for r in q(db, f"select coalesce(ty,'?'), count(*) from node_text where props::text ~ '{rx}' group by 1")}
    cl = "select distinct node_id from node_text where ty='Claim' and props::text ~ '" + rx + "'"
    out["claims_ever_with_marker"] = int(q(db, f"select count(*) from ({cl}) c")[0][0])
    out["cited_by_latest_packs"] = int(q(db, f"""select count(*) from (select distinct on (node_id) node_id, props from node_text where ty='Pack' order by node_id, seq desc) p
        where exists (select 1 from jsonb_array_elements_text(p.props->'citations') c where c::uuid in ({cl}))""")[0][0])
    ecs = q(db, "select min(seq) from commits where meta->>'message' ilike '%%erase%%' and at >= to_timestamp(%s)" % (float(e.get("t_epoch", 0)) - 1))
    eseq = ecs[0][0] if ecs and ecs[0][0] else None
    out["erasure_commit_seq_first"] = eseq
    if eseq:
        out["pack_versions_citing_after_erase"] = int(q(db, f"""select count(*) from node_text p where ty='Pack' and seq > {eseq}
          and exists (select 1 from jsonb_array_elements_text(p.props->'citations') c where c::uuid in ({cl}))""")[0][0])
        out["claims_first_written_after_erase"] = int(q(db, f"""select count(*) from (select node_id, min(seq) s from node_text where ty='Claim' and props::text ~ '{rx}' group by 1) t where s > {eseq}""")[0][0])
    out["commits_by_erase_message"] = {r[0]: [int(r[1]), int(r[2])] for r in q(db, "select regexp_replace(meta->>'message','[0-9]+','N','g'), count(*), count(*) filter (where redacted) from commits where meta->>'message' ilike '%erase%' or meta->>'message' ilike '%purge%' or meta->>'message' ilike '%settle%' group by 1")}
    out["redacted_commits"] = int(q(db, "select count(*) from commits where redacted")[0][0])
    out["jobs_erasure"] = {f"{r[0]}:{r[1]}": int(r[2]) for r in q(db, "select kind, ev, count(*) from spike_joblog where kind in ('PurgeErased','Settle') group by 1,2")}
    out["jobs_left"] = [r for r in q(db, "select coalesce(kind,'?'), state, count(*) from jobs group by 1,2")]
    print(json.dumps(out))


def source_mode(db, e, out):
    """The sources the harness erased (oldest = a seeded source cited by packs, newest = a save still queued): claims derived from them (edge `derived_from`), whether any is still
    active or still holds its statement, whether a latest pack cites one, packs written after the erasure that cite one, claims or edges from the source written after the erasure."""
    res = []
    for s in e.get("sources", []):
        r = {k: s.get(k) for k in ("which", "status", "attempts", "secs", "statuses", "resp", "error")}
        sid = s.get("id")
        if sid and s.get("status") == 200:
            assert re.fullmatch(r"[0-9a-f-]{36}", sid), sid
            edges = f"select distinct from_id from edge_versions where ty='derived_from' and to_id = '{sid}'"
            ecs = q(db, f"select min(seq) from commits where meta->>'message' like 'erase source {sid[:8]}%' or meta->>'message' like '%{sid}%'")
            ec = ecs[0][0] if ecs and ecs[0][0] else None
            if ec is None:
                ecs = q(db, f"select min(c.seq) from commits c where c.at >= to_timestamp({float(s['t_epoch']) - 1}) and c.meta->>'message' ilike 'erase%'")
                ec = ecs[0][0] if ecs and ecs[0][0] else None
            r["erasure_commit_seq"] = ec
            r["claims_derived_from_source"] = int(q(db, f"select count(*) from ({edges}) c")[0][0])
            r["claims_latest_not_erased"] = int(q(db, f"""select count(*) from (select distinct on (node_id) node_id, props from node_text where ty='Claim' and node_id in ({edges}) order by node_id, seq desc) t
                where props->>'status' <> 'retracted' or props->>'statement' like 'Marker %'""")[0][0])
            r["claim_versions_with_text"] = int(q(db, f"select count(*) from node_text where ty='Claim' and node_id in ({edges}) and props->>'statement' like 'Marker %'")[0][0])
            r["cited_by_latest_packs"] = int(q(db, f"""select count(*) from (select distinct on (node_id) node_id, props from node_text where ty='Pack' order by node_id, seq desc) p
                where exists (select 1 from jsonb_array_elements_text(p.props->'citations') c where c::uuid in ({edges}))""")[0][0])
            if ec:
                r["pack_versions_citing_after_erase"] = int(q(db, f"""select count(*) from node_text p where ty='Pack' and seq > {ec}
                    and exists (select 1 from jsonb_array_elements_text(p.props->'citations') c where c::uuid in ({edges}))""")[0][0])
                r["derived_from_edges_written_after_erase"] = int(q(db, f"select count(*) from edge_versions where ty='derived_from' and to_id = '{sid}' and seq > {ec}")[0][0])
        res.append(r)
    out["sources"] = res
    out["redacted_commits"] = int(q(db, "select count(*) from commits where redacted")[0][0])
    out["erasure_commits"] = int(q(db, "select count(*) from commits where meta->>'message' like 'erase source%'")[0][0])
    out["jobs_erasure"] = {f"{r[0]}:{r[1]}": int(r[2]) for r in q(db, "select kind, ev, count(*) from spike_joblog where kind in ('PurgeErased','Settle') group by 1,2")}
    out["jobs_left"] = [r for r in q(db, "select coalesce(kind,'?'), state, count(*) from jobs group by 1,2")]
    print(json.dumps(out))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
