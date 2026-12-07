#!/usr/bin/env python3
"""Spike 0138: generate a tenant's node_text / node_versions rows and a query set, and load them.

usage: gen.py CORPUS(template|varied) SIZE   (connection settings come from PG* environment variables)

Everything is a function of (corpus, SIZE-prefix, fixed seeds): the first N nodes of the stream are the same
for every SIZE, so 10,000 is a prefix of 100,000 is a prefix of 500,000.
"""
import hashlib, json, os, random, re, subprocess, sys, time

TENANT = "00000000-0000-4000-8000-00000000138a"
SEED = 138
HERE = os.path.dirname(os.path.abspath(__file__))
WORK = os.environ.get("WORK138", "/tmp/claude-0/-home-user-knowledge-ops/70d0a72b-51db-5108-9036-3b03faf4057c/scratchpad/w138")

# --- template corpus: exactly what scripts/load/loadgen.py writes (write_chat / FACT message)
ITEMS = ["widget", "gasket", "bearing", "pallet", "invoice", "contract", "firmware", "turbine", "sensor",
         "rebate", "tariff", "audit", "license", "forklift", "freezer", "router", "valve", "ledger",
         "harness", "coupling"] * 10
ITEMS = [f"{w}{i}" for i, w in enumerate(ITEMS)]
SITES = ["annex", "depot", "harbour", "plant", "campus", "yard"]

# --- varied corpus: common English function words (most frequent first) + a pseudo vocabulary
FUNC = """the of and to a in is that it for was on with as be by at this have from or an are not but had they which
you were all we there their been has when who will more no if out so said what up its about than into them can only
other new some could time these two may then do first any my now such like our over man me even most made after also
did many before must through back years where much your way well down should because each just those people how too
little state good very make world still own see men work long get here between both life being under never day same
another know while last might us great old year off come since against go came right used take three""".split()
VOCAB_SIZE = 30000
ZIPF_S = 1.0
FUNC_SHARE = 0.45


def make_vocab():
    r = random.Random(SEED + 1)
    cons, vows = "bcdfghjklmnprstvwz", "aeiou"
    seen, out = set(FUNC) | {"null", "fact"}, []
    while len(out) < VOCAB_SIZE:
        syl = r.choice([2, 3, 3, 4])
        w = "".join(r.choice(cons) + r.choice(vows) + (r.choice("nrsl") if r.random() < 0.3 else "") for _ in range(syl))
        if w not in seen:
            seen.add(w)
            out.append(w)
    return out


def cum(weights):
    t, out = 0.0, []
    for w in weights:
        t += w
        out.append(t)
    return out


def tokens(text):
    return sorted(set(re.findall(r"[0-9a-z]+", text.lower())))


class Corpus:
    def __init__(self, kind):
        self.kind = kind
        self.rng = random.Random(SEED + (0 if kind == "template" else 7))
        self.seq = 0
        if kind == "varied":
            vocab = make_vocab()
            self.words = FUNC + vocab
            fw = [1.0 / (r + 1) ** ZIPF_S for r in range(len(FUNC))]
            cw = [1.0 / (r + 1) ** ZIPF_S for r in range(len(vocab))]
            fs, cs = sum(fw), sum(cw)
            w = [FUNC_SHARE * x / fs for x in fw] + [(1 - FUNC_SHARE) * x / cs for x in cw]
            self.cw = cum(w)

    def statement(self):
        r = self.rng
        if self.kind == "template":
            self.seq += 1
            tok = f"Wc1x{r.randrange(8)}x{self.seq}z"
            return f"FACT Marker {tok} was recorded by the {r.choice(ITEMS)} team at the {r.choice(SITES)}."
        n = r.randint(8, 25)
        words = r.choices(self.words, cum_weights=self.cw, k=n)
        s = " ".join(words)
        return s[0].upper() + s[1:] + "."


def nid(kind, i):
    return "%08x-0000-4000-8000-%012x" % (kind, i + 1)


def claim_props(stmt):
    uid = hashlib.sha1(stmt.encode()).hexdigest()[:12]
    return {"statement": stmt, "kind": "fact", "predicate": f"fact_{uid}", "object_value": uid}


def tok_array(props):
    ws = set()
    for v in props.values():
        ws.update(tokens(v))
    return "{" + ",".join(sorted(ws)) + "}"


def generate(kind, n):
    os.makedirs(WORK, exist_ok=True)
    c = Corpus(kind)
    ft = open(f"{WORK}/{kind}_{n}_text.tsv", "w")
    fv = open(f"{WORK}/{kind}_{n}_ver.tsv", "w")
    cur = []
    stats = {"claims": n, "old_versions": 0, "deleted": 0, "sources": 0}
    ctr = random.Random(SEED + 99)

    def put_text(node, seq, props):
        ft.write(f"{TENANT}\t{node}\t{seq}\t{json.dumps(props)}\t{tok_array(props)}\n")

    def put_ver(node, seq, deleted, ty):
        fv.write(f"{TENANT}\t{node}\t{seq}\t1\t{'t' if deleted else 'f'}\t{ty}\t[]\t[]\n")

    for i in range(n):
        node = nid(1, i)
        s0 = 1 + i // 10
        if ctr.random() < 0.08:  # an older version with other text, superseded by the one below
            put_text(node, s0, claim_props(c.statement()))
            put_ver(node, s0, False, "Claim")
            s1 = 100_000_000 + i
            stats["old_versions"] += 1
        else:
            s1 = s0
        st = c.statement()
        cur.append(st)
        put_text(node, s1, claim_props(st))
        put_ver(node, s1, False, "Claim")
        if ctr.random() < 0.02:  # deleted later: the text row stays, the structure row hides it
            put_ver(node, 200_000_000 + i, True, "Claim")
            stats["deleted"] += 1
            cur[-1] = st  # still drawable as a query text
        if i % 10 == 0:  # one other-type node per ten claims
            sn = nid(2, i // 10)
            put_text(sn, s0, {"text": c.statement(), "title": "doc"})
            put_ver(sn, s0, False, "Source")
            stats["sources"] += 1
    ft.close(); fv.close()
    q = random.Random(SEED + 1000 + n)
    whole, short = [], []
    for _ in range(200):
        whole.append(tokens(cur[q.randrange(n)]))
    for _ in range(200):
        t = tokens(cur[q.randrange(n)])
        short.append(sorted(q.sample(t, min(len(t), q.choice([1, 2, 3])))))
    json.dump({"whole": whole, "short": short, "stats": stats}, open(f"{WORK}/{kind}_{n}_queries.json", "w"))
    return stats


DDL = """
CREATE SCHEMA {s};
SET search_path = {s};
CREATE TABLE node_versions (tenant uuid NOT NULL, node_id uuid NOT NULL, seq bigint NOT NULL, line bigint NOT NULL,
  deleted boolean NOT NULL, ty text, labels jsonb, scopes jsonb, PRIMARY KEY (tenant, node_id, seq));
CREATE INDEX node_versions_ty ON node_versions (tenant, ty, node_id, seq) WHERE NOT deleted;
CREATE TABLE node_text (tenant uuid NOT NULL, node_id uuid NOT NULL, seq bigint NOT NULL, props jsonb NOT NULL,
  tokens text[] NOT NULL, PRIMARY KEY (tenant, node_id, seq)) PARTITION BY LIST (tenant);
CREATE INDEX node_text_props ON ONLY node_text USING gin (props jsonb_path_ops) WITH (fastupdate = off);
CREATE TABLE node_text_p (LIKE node_text INCLUDING DEFAULTS);
ALTER TABLE node_text_p ALTER COLUMN props SET STATISTICS 0, ALTER COLUMN tokens SET STATISTICS 0;
ALTER TABLE node_text ATTACH PARTITION node_text_p FOR VALUES IN ('{t}');
"""
POST = """
SET search_path = {s};
SET maintenance_work_mem = '512MB';
\\timing on
CREATE INDEX node_text_tokens ON node_text USING gin (tokens);
VACUUM (ANALYZE) node_versions;
VACUUM (ANALYZE) node_text_p;
"""


def psql(sql=None, stdin=None, db="ko_w138"):
    cmd = ["psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-d", db]
    if sql is not None:
        cmd += ["-c", sql]
    return subprocess.run(cmd, stdin=stdin, capture_output=True, text=True, check=True).stdout


def load(kind, n):
    s = f"{'t' if kind == 'template' else 'v'}{n}"
    t0 = time.time()
    psql(f"DROP SCHEMA IF EXISTS {s} CASCADE")
    psql(DDL.format(s=s, t=TENANT))
    for tbl, f in (("node_text_p", "text"), ("node_versions", "ver")):
        pr = subprocess.Popen(["psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-d", "ko_w138"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        pr.stdin.write(f"SET search_path = {s};\nCOPY {tbl} FROM STDIN;\n")
        with open(f"{WORK}/{kind}_{n}_{f}.tsv") as fh:
            for chunk in iter(lambda: fh.read(1 << 20), ""):
                pr.stdin.write(chunk)
        pr.stdin.write("\\.\n")
        pr.stdin.close()
        err = pr.stderr.read()
        if pr.wait() != 0:
            raise RuntimeError(err)
    t1 = time.time()
    subprocess.run(["psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-d", "ko_w138"], input=POST.format(s=s).replace("\\timing on", ""),
                   capture_output=True, text=True, check=True)
    print(f"{s}: copy {t1 - t0:.0f}s, indexes+vacuum {time.time() - t1:.0f}s", flush=True)
    for f in ("text", "ver"):
        os.remove(f"{WORK}/{kind}_{n}_{f}.tsv")


if __name__ == "__main__":
    kind, n = sys.argv[1], int(sys.argv[2])
    t0 = time.time()
    st = generate(kind, n)
    print(kind, n, st, f"generated in {time.time() - t0:.0f}s", flush=True)
    load(kind, n)
