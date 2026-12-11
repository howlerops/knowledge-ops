#!/usr/bin/env python3
"""Spike 0200: grows one tenant by copying a real, API-seeded tenant's commit history in bulk (staged, resumable, offline: the server must be stopped).

    python3 -I bulkclone.py template DB          # once: fixes the template = everything committed so far (commits with seq <= its largest), writes $ROOT/bulk/template.json
    python3 -I bulkclone.py grow DB RECORDS      # appends copies of the template until the tenant holds at least RECORDS records (template records * (1 + replicas))
    python3 -I bulkclone.py status DB

What a copy ("replica") is. The template is the tenant the harness seeded through the HTTP API with the stub model (chat saves and file uploads, every job drained). A replica appends the
template's own commits again, in their order, to `main` as a linear history, with:
  * new ids for every node and edge the template created, except the *shared* ones, which keep their ids: people, roles, the ontology and the org and person Scope nodes. The Company entities (the
    subjects claims are about) and their Packs are copied too, each copy with its own name, unless KO_BULK_SHARED_ENTITIES=1 (then they are shared and the harness' 200 entities hold records/200 claims
    each). Claims, turns, sources, capture proposals, threads, thread scopes, files, documents and audit entries are always new;
  * every uuid inside a copied row's properties, labels, scopes and commit meta remapped the same way (so a claim's `derived_from`, a turn's thread, a scope's `thread:<id>` name follow);
  * the harness' marker token (`W{c|f}RUNxWHOxNz`) made unique per replica (`...xREPz`) so no two records share a token; dates moved to one day per replica (replica 1 the oldest) so
    that the live saves of a row are the newest records; the search words (`node_text.tokens`) recomputed from the copied properties with the store's own rule (lower-cased alphanumeric words
    of every string value, distinct);
  * new commit ids (sha-256 of tenant, replica, original id; **not** the content hash the store computes: nothing re-derives it on read), new sequence values from `ko_seq`, parents chained
    from the current head of `main`, the head's line and lineage, depth + 1.
What differs from records saved through the API: no model call, no conflict check at save (the template's own `Conflict` outcomes are not repeated: the stub finds none in these records), no
pack refresh (packs are the template's, built over the template's claims), no job rows, no usage events, no sessions; file bytes in the vault are the template's (copies of a FileItem share one
blob); every copy of a template record has the same text apart from its token; the person nodes are the harness' 128 (no new people). `node_text` rows are written directly into the tenant's partition
(the GIN indexes on it are in place and maintained by the inserts, as for the server's own writes).
"""
import csv
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import time
import uuid

ROOT = os.environ.get("KO_LOAD_ROOT", "/var/tmp/ko-load200")
BULK = ROOT + "/bulk"
PSQL = ["psql", "-h", "127.0.0.1", "-p", "55432", "-U", "ko", "-v", "ON_ERROR_STOP=1", "-X", "-q"]
UUID_RE = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
MARKER_RE = re.compile(r"(W[cf][0-9a-f]{6}x\d+x\d+)z")
WORD_RE = re.compile(r"[^\W_]+")
BASE_DATE = "2026-12-11"
# KO_BULK_SHARED_ENTITIES=1: the Company entities and their Packs are shared by every replica (the 200 subjects of the harness stay 200: a replica's claims all point at them, so a subject has
# records/200 claims). Default: they are copied too, each copy with its own name ("Harness58 x17"), so a replica's claims are about that replica's entities and the live saves (which resolve a
# name to the template's own entity) meet only the template's claims about it.
SHARED_ENTITIES = os.environ.get("KO_BULK_SHARED_ENTITIES") == "1"
SHARED_TYPES = ("Person", "Role", "OntologyType") + (("Company", "Pack") if SHARED_ENTITIES else ())
NAME_RE = re.compile(r'("name": ")([^"]*)"')
csv.field_size_limit(1 << 30)


def sql(db, q, args=()):
    r = subprocess.run(PSQL + ["-d", db, "-At", "-F", "\t", *args, "-c", q], capture_output=True, text=True)
    if r.returncode:
        sys.exit("psql: " + r.stderr[:500])
    return r.stdout


def copy_out(db, q):
    r = subprocess.run(PSQL + ["-d", db, "-c", f"COPY ({q}) TO STDOUT WITH (FORMAT csv)"], capture_output=True, text=True)
    if r.returncode:
        sys.exit("psql: " + r.stderr[:500])
    return list(csv.reader(io.StringIO(r.stdout)))


def pg_array(text):
    """'{a,b}' of uuids / plain words (no quoting needed) -> list."""
    t = text.strip()
    return [x for x in t[1:-1].split(",") if x] if t not in ("", "{}") else []


def split_ids(text, ids):
    """Text with its cloned-id uuids cut out: [lit, id, lit, id, ..., lit]; uuids that are not cloned stay in the literals."""
    out, last = [], 0
    for m in UUID_RE.finditer(text):
        if m.group(0) in ids:
            out.append(text[last:m.start()])
            out.append(m.group(0))
            last = m.end()
    out.append(text[last:])
    return out


def tokens_of(props_text):
    try:
        v = json.loads(props_text)
    except ValueError:
        return []
    words = set()
    stack = [v]
    while stack:
        x = stack.pop()
        if isinstance(x, str):
            words.update(w.lower() for w in WORD_RE.findall(x))
        elif isinstance(x, list):
            stack.extend(x)
        elif isinstance(x, dict):
            stack.extend(x.values())
    return sorted(words)


def make_template(db):
    tenant = sql(db, "select tenant from graphs").strip()
    tmax = int(sql(db, "select max(seq) from commits").strip())
    shared = set(r[0] for r in copy_out(db, "select distinct node_id from node_versions where ty in (%s)" % ",".join("'%s'" % t for t in SHARED_TYPES)))
    # Scope nodes: the thread scopes ("thread:<id>") are copied, the org and person scopes are shared
    for nid, props in copy_out(db, "select v.node_id, t.props::text from node_versions v join node_text t on t.tenant = v.tenant and t.node_id = v.node_id and t.seq = v.seq where v.ty = 'Scope'"):
        if not json.loads(props).get("name", "").startswith("thread:"):
            shared.add(nid)
    allnodes = set(r[0] for r in copy_out(db, f"select distinct node_id from node_versions where seq <= {tmax}"))
    cloned_nodes = allnodes - shared
    edges = copy_out(db, f"select seq, edge_id, deleted, coalesce(ty,''), coalesce(from_id::text,''), coalesce(to_id::text,''), coalesce(props::text,'') from edge_versions where seq <= {tmax} order by seq, edge_id")
    cloned_edges = set(e[1] for e in edges if e[4] in cloned_nodes or e[5] in cloned_nodes)
    nv = copy_out(db, f"select v.seq, v.node_id, v.deleted, coalesce(v.ty,''), coalesce(v.labels::text,''), coalesce(v.scopes::text,''), coalesce(t.props::text,'x') from node_versions v left join node_text t on t.tenant = v.tenant and t.node_id = v.node_id and t.seq = v.seq where v.seq <= {tmax} order by v.seq, v.node_id")
    cm = copy_out(db, f"select seq, id, meta::text, at::text, depth from commits where seq <= {tmax} order by seq")
    ids = cloned_nodes | cloned_edges
    by_seq_n, by_seq_e = {}, {}
    for r in nv:
        if r[1] in cloned_nodes:
            by_seq_n.setdefault(int(r[0]), []).append(r)
    for r in edges:
        if r[1] in cloned_edges:
            by_seq_e.setdefault(int(r[0]), []).append(r)
    commits = []
    for seq, cid, meta, at, depth in cm:
        s = int(seq)
        if s in by_seq_n or s in by_seq_e:
            commits.append({"seq": s, "id": cid, "meta": meta, "at": at,
                            "nodes": [{"id": r[1], "del": r[2] == "t", "ty": r[3], "labels": r[4], "scopes": r[5], "props": None if r[6] == "x" and r[2] == "t" else r[6]} for r in by_seq_n.get(s, [])],
                            "edges": [{"id": r[1], "del": r[2] == "t", "ty": r[3], "from": r[4], "to": r[5], "props": r[6]} for r in by_seq_e.get(s, [])]})
    records = len([1 for c in commits for n in c["nodes"] if n["ty"] in ("Turn", "FileItem")])
    # distinct record nodes, not versions
    rec_nodes = set(n["id"] for c in commits for n in c["nodes"] if n["ty"] in ("Turn", "FileItem"))
    tpl = {"tenant": tenant, "tmax": tmax, "records": len(rec_nodes), "commits": commits, "ids": sorted(ids)}
    os.makedirs(BULK, exist_ok=True)
    with open(BULK + "/template.json", "w") as f:
        json.dump(tpl, f)
    sql(db, "create table if not exists ko200_bulk (replica int primary key, records int not null, first_seq bigint not null, last_seq bigint not null, at timestamptz default now())")
    print(f"template: tenant {tenant} commits<= {tmax}, {len(commits)} commits kept of {len(cm)}, {len(rec_nodes)} records, {len(cloned_nodes)} nodes and {len(cloned_edges)} edges copied, {len(shared)} nodes shared", flush=True)
    del records


class Gen:
    def __init__(self, tpl):
        self.tenant = tpl["tenant"]
        self.records = tpl["records"]
        self.ids = set(tpl["ids"])
        self.commits = []
        for c in tpl["commits"]:
            nodes = []
            for n in c["nodes"]:
                nodes.append((n["id"], n["del"], n["ty"], split_ids(n["labels"], self.ids), split_ids(n["scopes"], self.ids),
                              split_ids(n["props"], self.ids) if n["props"] is not None else None))
            edges = [(e["id"], e["del"], e["ty"], e["from"], e["to"], split_ids(e["props"], self.ids)) for e in c["edges"]]
            self.commits.append((c["seq"], c["id"], split_ids(c["meta"], self.ids), c["at"], nodes, edges))

    def run(self, r, head, seq_next, w_commits, w_nv, w_nt, w_ev):
        """Writes replica r after `head` = (id, seq, line, depth, lin_lines, lin_max); returns the new head and the next sequence value."""
        day = time.strftime("%Y-%m-%d", time.gmtime(time.mktime(time.strptime(BASE_DATE, "%Y-%m-%d")) - (400 - r) * 86400))
        cache = {}
        tenant = self.tenant

        def nid(old):
            v = cache.get(old)
            if v is None:
                v = str(uuid.UUID(bytes=hashlib.sha256(f"{r}/{old}".encode()).digest()[:16]))
                cache[old] = v
            return v

        def join(segs):
            if len(segs) == 1:
                s = segs[0]
            else:
                parts = [segs[0]]
                for i in range(1, len(segs), 2):
                    parts.append(nid(segs[i]))
                    parts.append(segs[i + 1])
                s = "".join(parts)
            return s

        def fix(segs):
            s = join(segs)
            s = MARKER_RE.sub(r"\1x%dz" % r, s)
            return s.replace(BASE_DATE, day)

        pid, pseq, line, depth, lin_lines, lin_max = head
        for oseq, oid, meta, at, nodes, edges in self.commits:
            seq = seq_next
            seq_next += 1
            cid = hashlib.sha256(f"{tenant}|{r}|{oid}".encode()).hexdigest()
            depth += 1
            lm = lin_max[:-1] + [seq]
            cn = sorted(nid(n[0]) for n in nodes)
            ce = sorted(nid(e[0]) for e in edges)
            w_commits.writerow([tenant, seq, cid, "{" + pid + "}", fix(meta), at.replace(BASE_DATE, day), line, depth,
                                "{" + ",".join(map(str, lin_lines)) + "}", "{" + ",".join(map(str, lm)) + "}",
                                "{" + ",".join(cn) + "}", "{" + ",".join(ce) + "}", "f"])
            for n in nodes:
                node = nid(n[0])
                dele = n[1]
                w_nv.writerow([tenant, node, seq, line, "t" if dele else "f", "" if dele else n[2], "" if dele else fix(n[3]), "" if dele else fix(n[4])])
                if n[5] is not None and not dele:
                    props = fix(n[5])
                    if n[2] == "Company":
                        props = NAME_RE.sub(lambda m: '%s%s x%d"' % (m.group(1), m.group(2), r), props, count=1)
                    w_nt.writerow([tenant, node, seq, props, "{" + ",".join('"%s"' % t for t in tokens_of(props)) + "}", n[2]])
            for e in edges:
                dele = e[1]
                w_ev.writerow([tenant, nid(e[0]), seq, line, "t" if dele else "f", "" if dele else e[2], "" if dele else nid(e[3]) if e[3] in self.ids else e[3],
                               "" if dele else nid(e[4]) if e[4] in self.ids else e[4], "" if dele else fix(e[5])])
            pid, lin_max = cid, lm
        return (pid, seq_next - 1, line, depth, lin_lines, lin_max), seq_next


def grow(db, target, batch=5):
    tpl = json.load(open(BULK + "/template.json"))
    tenant = tpl["tenant"]
    part = "node_text_" + tenant.replace("-", "")
    g = Gen(tpl)
    per = g.records
    nrep = lambda: int(sql(db, "select coalesce(max(replica),0) from ko200_bulk").strip())
    while True:
        done = nrep()
        base = int(sql(db, f"select count(distinct node_id) from node_versions where ty in ('Turn','FileItem') and seq <= {tpl['tmax']}").strip())
        have = base + done * per
        if have >= target:
            print(f"at {have} records (template {base}, {done} replicas of {per})", flush=True)
            return
        free = os.statvfs("/").f_bavail * os.statvfs("/").f_frsize / 1e9
        if free < 6.5:
            print(f"STOP: free disk {free:.1f} GB", flush=True)
            sys.exit(4)
        todo = min(batch, -(-(target - have) // per))
        row = sql(db, f"select head_id, head_seq, head_line, head_depth, lin_lines, lin_max from branches where tenant='{tenant}' and name='main'").strip().split("\t")
        head = (row[0], int(row[1]), int(row[2]), int(row[3]), [int(x) for x in row[4].strip("{}").split(",")], [int(x) for x in row[5].strip("{}").split(",")])
        seq0 = max(int(sql(db, "select last_value from ko_seq").strip()), head[1]) + 1
        t0 = time.time()
        files = {k: open(f"{BULK}/{k}.csv", "w", newline="") for k in ("commits", "nv", "nt", "ev")}
        ws = {k: csv.writer(f) for k, f in files.items()}
        seq_next = seq0
        marks = []
        for r in range(done + 1, done + 1 + todo):
            s0 = seq_next
            head, seq_next = g.run(r, head, seq_next, ws["commits"], ws["nv"], ws["nt"], ws["ev"])
            marks.append((r, s0, seq_next - 1))
        for f in files.values():
            f.close()
        t1 = time.time()
        script = "\n".join([
            "BEGIN;", "SET LOCAL synchronous_commit = off;", "SET LOCAL maintenance_work_mem = '512MB';",
            f"\\copy commits (tenant, seq, id, parents, meta, at, line, depth, lin_lines, lin_max, changed_nodes, changed_edges, redacted) from '{BULK}/commits.csv' with (format csv)",
            f"\\copy node_versions (tenant, node_id, seq, line, deleted, ty, labels, scopes) from '{BULK}/nv.csv' with (format csv)",
            f"\\copy {part} (tenant, node_id, seq, props, tokens, ty) from '{BULK}/nt.csv' with (format csv)",
            f"\\copy edge_versions (tenant, edge_id, seq, line, deleted, ty, from_id, to_id, props) from '{BULK}/ev.csv' with (format csv)",
            f"UPDATE lines SET tip_seq = {head[1]} WHERE tenant = '{tenant}' AND line = {head[2]};",
            f"UPDATE branches SET head_id = '{head[0]}', head_seq = {head[1]}, head_line = {head[2]}, head_depth = {head[3]}, lin_lines = '{{{','.join(map(str, head[4]))}}}', lin_max = '{{{','.join(map(str, head[5]))}}}' WHERE tenant = '{tenant}' AND name = 'main';",
            f"SELECT setval('ko_seq', {head[1]});",
            *[f"INSERT INTO ko200_bulk (replica, records, first_seq, last_seq) VALUES ({r}, {per}, {a}, {b});" for r, a, b in marks],
            "COMMIT;"])
        r_ = subprocess.run(PSQL + ["-d", db, "-f", "-"], input=script, capture_output=True, text=True)
        if r_.returncode:
            sys.exit("load failed: " + r_.stderr[:800])
        t2 = time.time()
        print(f"replicas {marks[0][0]}..{marks[-1][0]}: generated {t1 - t0:.1f} s, loaded {t2 - t1:.1f} s, now {base + (done + todo) * per} records, free {free:.1f} GB", flush=True)


if __name__ == "__main__":
    cmd, db = sys.argv[1], sys.argv[2]
    if cmd == "template":
        make_template(db)
    elif cmd == "grow":
        grow(db, int(sys.argv[3]), int(sys.argv[4]) if len(sys.argv) > 4 else 5)
    elif cmd == "status":
        print(sql(db, "select count(*), coalesce(max(replica),0), coalesce(sum(records),0) from ko200_bulk"))
