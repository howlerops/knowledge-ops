#!/usr/bin/env python3
"""Run the eval scenarios N times against one model, each time on a fresh server.

    python3 evals/bench.py --server-bin target/debug/ko-server --label openai \\
        --model gpt-6.2-astra --runs 3 -- KO_PROVIDER=openai
    python3 evals/bench.py ... --tags hard     # only the hard scenarios (core, hard or both)

Everything after `--` is NAME=VALUE environment for the server (provider, base URL).
Each run starts a new in-memory server, runs `evals/run.py`, and writes
`evals/results/<utc stamp>-<label>-<model>-run<N>.json`. Then run `evals/compare.py`.

THIS COSTS REAL MONEY: the server calls the model provider for every step. It is never
part of scripts/check.sh. Python standard library only.
"""
import argparse, datetime, json, os, pathlib, secrets, signal, subprocess, sys, tempfile, time, urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent


def wait_healthy(url, proc, seconds=30):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    deadline = time.time() + seconds
    while time.time() < deadline:
        if proc.poll() is not None:
            return False
        try:
            with opener.open(url + "/healthz", timeout=2) as r:
                if r.status == 200:
                    return True
        except Exception:
            time.sleep(0.3)
    return False


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--server-bin", required=True)
    ap.add_argument("--label", required=True, help="provider label for the results, e.g. openai, zai")
    ap.add_argument("--model", required=True)
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--port", type=int, default=8099)
    ap.add_argument("--timeout", type=int, default=300, help="per-request timeout passed to run.py")
    ap.add_argument("--note", default="")
    ap.add_argument("--tags", default="", help="only scenarios with one of these comma-separated tags (core, hard); default all")
    ap.add_argument("env", nargs="*", help="NAME=VALUE for the server, after --")
    a = ap.parse_args()

    out_dir = ROOT / "evals" / "results"
    out_dir.mkdir(parents=True, exist_ok=True)
    url = f"http://127.0.0.1:{a.port}"
    extra = dict(e.split("=", 1) for e in a.env)
    safe_model = "".join(c if c.isalnum() or c in "-._" else "_" for c in a.model)

    for run in range(1, a.runs + 1):
        token = secrets.token_hex(16)  # per-run dev token; never written anywhere
        env = dict(os.environ, KO_BIND=f"127.0.0.1:{a.port}", KO_DEV_TENANT="northwind",
                   KO_DEV_TENANT_NAME="Northwind", KO_DEV_ADMIN_EMAIL="lea@northwind.example",
                   KO_DEV_TOKEN=token, KO_MODEL=a.model, **extra)
        log = tempfile.NamedTemporaryFile("w+", suffix=".log", delete=False)
        proc = subprocess.Popen([a.server_bin], env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            if not wait_healthy(url, proc):
                print(f"run {run}: server did not become healthy; see {log.name}", file=sys.stderr)
                return 2
            rows_file = tempfile.NamedTemporaryFile("r", suffix=".json", delete=False)
            started = datetime.datetime.now(datetime.timezone.utc)
            t0 = time.time()
            rc = subprocess.call([sys.executable, str(ROOT / "evals" / "run.py"), "--url", url, "--token", token,
                                  "--timeout", str(a.timeout), "--json", rows_file.name]
                                 + (["--scenario-tags", a.tags] if a.tags else []),
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            seconds = round(time.time() - t0, 1)
            try:
                rows = json.load(open(rows_file.name))
            except Exception:
                rows = []
            # Warnings only by kind: purpose and error kind, never content.
            text = open(log.name, errors="replace").read()
            retries = text.count("model call failed; retrying")
            failed_jobs = text.count("job failed")
            envelope = {"label": a.label, "model": a.model, "run": run, "started": started.isoformat(timespec="seconds"),
                        "seconds": seconds, "exit": rc, "retries": retries, "failed_jobs": failed_jobs,
                        "note": a.note, "tags": a.tags or "all", "server_env": {k: v for k, v in extra.items() if "KEY" not in k and "TOKEN" not in k},
                        "rows": rows}
            name = f"{started.strftime('%Y%m%dT%H%M%SZ')}-{a.label}-{safe_model}-run{run}.json"
            json.dump(envelope, open(out_dir / name, "w"), indent=1)
            rows_list = rows if isinstance(rows, list) else rows.get("rows", [])
            passed = sum(1 for r in rows_list if r.get("ok"))
            print(f"run {run}: {passed}/{len(rows_list)} passed in {seconds}s (retries {retries}, failed jobs {failed_jobs}) -> {name}")
        finally:
            proc.send_signal(signal.SIGTERM)
            try:
                proc.wait(timeout=10)
            except Exception:
                proc.kill()
    return 0


if __name__ == "__main__":
    sys.exit(main())
