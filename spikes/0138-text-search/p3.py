import os, shutil, run
os.environ["LABEL138"] = "p3"
for sch in ("v500000", "t500000"):
    for qk in ("whole", "short"):
        for cand in ("base", "exact_step", "cap5"):
            if shutil.disk_usage("/").free < 9e9: raise SystemExit("disk")
            r = run.bench(sch, cand, qk, 8, 2, 30, 200)
            print(sch, cand, qk, r["n_queries"], r["passes"][0], flush=True)
