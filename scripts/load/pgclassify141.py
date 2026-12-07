import sys,re,collections
c=collections.Counter(); ages=collections.defaultdict(list); n=0
for f in sys.argv[1:]:
    for l in open(f):
        if l.startswith("--probe") or not l.strip(): continue
        p=l.rstrip("\n").split("|",2)
        if len(p)<3: continue
        t,age,q=p
        n+=1
        qq=q.lower()
        if "unnest(t.tokens)" in qq or "tokens &&" in qq: k="text search"
        elif "t.props @>" in qq or ("from node_text t join" in qq and "select v.node_id, v.deleted" in qq): k="by-property read"
        elif "left join node_text" in qq and "v.node_id = $2" in qq: k="node by id"
        elif "left join node_text" in qq and "v.ty = $2" in qq: k="whole-type listing"
        elif "left join node_text" in qq: k="listing or by-id (text cut at 160 chars)"
        elif qq.startswith(("insert","update","delete","with src")) : k="commit / write"
        elif "from edge_versions" in qq: k="edges read"
        elif "from branches" in qq or "head_id" in qq or "from commits" in qq: k="branch head / lineage"
        elif qq.startswith(("begin","rollback","set local")): k="tx control"
        elif "autovacuum" in qq: k="autovacuum"
        elif "jobs" in qq: k="jobs queue"
        else: k="other: "+q[:70]
        c[k]+=1
        try: ages[k].append(float(age))
        except: pass
print("active statements:",n)
for k,v in c.most_common(): print(f"{v:5d} {100*v/n:5.1f}%  mean age {sum(ages[k])/max(1,len(ages[k])):.3f}s  max {max(ages[k]) if ages[k] else 0:.3f}  {k}")
