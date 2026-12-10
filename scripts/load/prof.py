#!/usr/bin/env python3
"""Poor-man's profiler (spec 0095): `prof.py PID N` takes N gdb stack samples of the running
server (the release binary keeps its symbols), skips parked threads, and prints which `ko_*`
function each busy thread was in (leaf first) and the chain of crates above it. Each sample
stops the process for under a second, so a profiled level is slower than an unprofiled one.
Only attaches to the pid it is given.
"""
import subprocess,sys,re,collections,time
pid=sys.argv[1]; n=int(sys.argv[2])
first=collections.Counter(); chain=collections.Counter(); busy=0
leaf=collections.Counter(); full=collections.Counter()  # spec 0124: extra tallies, printed after the old ones
for i in range(n):
    out=subprocess.run(["gdb","-p",pid,"-batch","-ex","thread apply all bt 40"],capture_output=True,text=True,timeout=120).stdout
    for th in out.split("\nThread ")[1:]:
        if "park_condvar" in th or "epoll_wait" in th or "futex_wait" in th and "ko_" not in th: continue
        frames=re.findall(r"^#\d+\s+(?:0x[0-9a-f]+ in )?(.*?) \(",th,re.M)
        ko=[f for f in frames if re.search(r"\bko_[a-z_]+::",f)]
        if not ko: continue
        busy+=1
        leaf[re.sub(r'::\{closure#\d+\}','',frames[0])[:110]]+=1
        full[' < '.join(re.sub(r'::\{closure#\d+\}','',f)[:70] for f in ko[:5])]+=1
        first[re.sub(r"::\{closure#\d+\}","",ko[0])[:140]]+=1
        # the outermost engine-level frames: collect distinct ko_ crate::module prefixes along the stack
        seen=[]
        for f in ko:
            m=re.search(r"(ko_[a-z_]+::[a-z_]+(?:::[a-zA-Z_]+)?)",f)
            if m and m.group(1) not in seen: seen.append(m.group(1))
        chain[" < ".join(seen[:6])]+=1
    time.sleep(1.5)
print("busy thread samples",busy)
for k,v in first.most_common(8): print(v,k)
print("--- chains")
for k,v in chain.most_common(8): print(v,k)
# spec 0124: the innermost frame of each busy thread whatever crate it is in, and the first five ko_ frames in full
print("--- leaf frames (innermost, any crate)")
for k,v in leaf.most_common(8): print(v,k)
print("--- full ko_ frames (innermost first)")
for k,v in full.most_common(8): print(v,k)
