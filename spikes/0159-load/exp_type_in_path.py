import gzip, re, subprocess, sys
DB="ko_w159"
PSQL=["psql","-h","127.0.0.1","-p","55432","-U","ko","-d",DB,"-Atq","-v","ON_ERROR_STOP=1"]
def q(sql): return subprocess.run(PSQL+["-c",sql],capture_output=True,text=True,check=True).stdout.strip()
sql_new=params=None; cur=None
for raw in gzip.open("/var/tmp/ko-load159/res/np-hlog.pglog.gz","rt",errors="replace"):
    if "execute" in raw and "WITH cand AS MATERIALIZED" in raw:
        cur=raw; sql_new=re.sub(r"^.*?execute [^:]*:\s*","",raw).strip(); continue
    if cur is not None:
        if raw.startswith("\t") or raw.startswith(" "): sql_new+=" "+raw.strip(); continue
        if "DETAIL:  parameters:" in raw: params=raw.split("parameters:",1)[1].strip(); break
        cur=None
sql_new=re.sub(r"\s+"," ",sql_new)
pm=dict((m.group(1),m.group(2)) for m in re.finditer(r"\$(\d+) = '((?:[^']|'')*)'",params))
part=q("select relname from pg_class where relname like 'node_text_0%' and relkind='r' limit 1")
q("CREATE OR REPLACE FUNCTION node_text_key2(ty text, props jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$ SELECT jsonb_build_object(ty, props) $$")
t0=q("select clock_timestamp()")
q(f"CREATE INDEX IF NOT EXISTS {part}_typed2 ON {part} USING gin ((node_text_key2(ty, props)) jsonb_path_ops) WITH (fastupdate = off)")
print("index built; size", q(f"select pg_size_pretty(pg_relation_size('{part}_typed2'))"))
q("ANALYZE "+part)
# the experimental statement: type in the path, two probes (no NULL-type probes)
exp0=sql_new
exp=sql_new.replace("node_text_key(","node_text_key2(")
exp=re.sub(r"\s*OR node_text_key2\(t\.ty, t\.props\) @> node_text_key2\(NULL::text, \$[56]::jsonb\)","",exp)
assert "NULL::text" not in exp, exp[:600]
top=q("select props->>'subject' from "+part+" where ty='Claim' group by 1 order by count(*) desc limit 1")
mid=q("select s from (select props->>'subject' s, count(*) c from "+part+" where ty='Claim' group by 1) t order by c, s limit 1 offset 100")
exp_t2p=re.sub(r"\s*OR node_text_key\(t\.ty, t\.props\) @> node_text_key\(NULL::text, \$[56]::jsonb\)","",exp0)
assert "NULL::text" not in exp_t2p
for label,val in (("top subject",top),("median subject",mid)):
    p5,p6='{"subject": "%s"}'%val,'{"subject": ["%s"]}'%val
    for name,sql in (("after 0157 (typed, 4 probes)",sql_new),("typed, the two NULL-type probes removed",exp_t2p),("type in the path (typed2, 2 probes)",exp)):
        script=[f"PREPARE s(uuid, text, bigint[], bigint[], jsonb, jsonb) AS {sql};"]
        for _ in range(5):
            script.append(f"EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) EXECUTE s('{pm['1']}'::uuid, 'Claim', '{pm['3']}'::bigint[], '{pm['4']}'::bigint[], '{p5}'::jsonb, '{p6}'::jsonb);")
        r=subprocess.run(PSQL+["-c","\n".join(script)],capture_output=True,text=True)
        ex=sorted(float(x) for x in re.findall(r"Execution Time: ([\d.]+)",r.stdout))
        rows=re.findall(r"actual rows=(\d+)",r.stdout)
        print(label,"|",name,"| median ms",ex[len(ex)//2] if ex else r.stderr[:300],"|",ex,"| rows",rows[0] if rows else "-")
