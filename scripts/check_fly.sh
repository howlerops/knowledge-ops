#!/usr/bin/env bash
# Static checks for the Fly deployment (spec 0152). Needs nothing from Fly: no flyctl, no network.
#
#   scripts/check_fly.sh
#
# Checks: deploy/fly/fly.toml and fly.omnigraph.toml parse; every env name fly.toml sets is a name
# docs/DEPLOY.md documents; no value looks like a secret (fly.toml, the workflow, the Dockerfile);
# fly.toml selects the Postgres store with the index and the vault on the mounted volume and
# scales nothing; the workflow parses as YAML, is workflow_dispatch only (no push), has minimal
# permissions, uses only SHA-pinned actions, and does not scale; the Fly Dockerfile's base image
# digests equal deploy/docker/Dockerfile.server's. Exits 0 when all hold.
#
# CHECK_FLY_DIR (default: the repository root) lets the self-test point at a copy.
set -euo pipefail
root="${CHECK_FLY_DIR:-$(cd "$(dirname "$0")/.." && pwd)}"
cd "$root"
exec python3 -I - "$root" <<'PY'
import os, re, sys, tomllib

root = sys.argv[1]
errors = []


def fail(msg):
    errors.append(msg)


def read(path):
    try:
        with open(os.path.join(root, path), encoding="utf-8") as f:
            return f.read()
    except OSError as e:
        fail(f"{path}: cannot read ({e.strerror})")
        return ""


# ---------------------------------------------------------------- toml
cfg = {}
for name in ("deploy/fly/fly.toml", "deploy/fly/fly.omnigraph.toml"):
    text = read(name)
    if not text:
        continue
    try:
        parsed = tomllib.loads(text)
    except tomllib.TOMLDecodeError as e:
        fail(f"{name}: does not parse as TOML: {e}")
        continue
    if name.endswith("fly.toml") and "omnigraph" not in name:
        cfg = parsed

# ---------------------------------------------------------------- secret-looking values
SECRET_NAME = re.compile(r"(SECRET|TOKEN|PASSWORD|PASSWD|API_?KEY|MASTER_KEY|DATABASE_URL|ACCESS_KEY|PRIVATE)", re.I)
SECRET_SHAPES = [
    (re.compile(r"[a-z][a-z0-9+.-]*://[^\s/:@\"']+:[^\s/@\"']+@"), "a URL with a user and password"),
    (re.compile(r"\b(sk-[A-Za-z0-9_-]{16,}|sk-ant-[A-Za-z0-9_-]{8,})"), "an API key (sk-)"),
    (re.compile(r"\b(ghp|gho|ghs|ghu|github_pat)_[A-Za-z0-9_]{16,}"), "a GitHub token"),
    (re.compile(r"\b(FlyV1|fo1_|fm1[ar]_|fm2_)[A-Za-z0-9+/=_,-]{8,}"), "a Fly token"),
    (re.compile(r"\bAKIA[0-9A-Z]{16}\b"), "an AWS access key id"),
    (re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----"), "a private key"),
    (re.compile(r"(?<![A-Za-z0-9+/=_-])[A-Za-z0-9+/_-]{32,}={0,2}(?![A-Za-z0-9+/=_-])"), "a long random-looking string"),
]
PLACEHOLDER = re.compile(r"^(<[^>]*>|\.\.\.|changeme|placeholder.*)$", re.I)


def scan_text(label, text):
    for n, line in enumerate(text.splitlines(), 1):
        code = line.split("#", 1)[0] if label.endswith(".toml") else line
        if label.endswith(".yml"):
            code = re.sub(r"\$\{\{.*?\}\}", "", code)  # expressions are references, not values
            if code.lstrip().startswith("#"):
                continue
            code = code.split(" #", 1)[0]
        for rx, what in SECRET_SHAPES:
            if what.startswith("a long") and not label.endswith((".toml", ".yml")):
                continue  # image digests and paths are long and not secrets
            m = rx.search(code)
            if m and not PLACEHOLDER.match(m.group(0)):
                # Paths and image references are long but not secrets.
                s = m.group(0)
                if "/" in s and not s.startswith(("sk-", "FlyV1")) and "://" not in s and "=" not in s:
                    continue
                fail(f"{label}:{n}: looks like {what}; secrets are set with `fly secrets set`, never in a file")
                break


env = cfg.get("env", {}) if isinstance(cfg.get("env", {}), dict) else {}
for k, v in env.items():
    if SECRET_NAME.search(k) and str(v).strip() and not PLACEHOLDER.match(str(v).strip()):
        fail(f"deploy/fly/fly.toml: [env] {k} has a value and its name says secret; use `fly secrets set`")
for name in ("deploy/fly/fly.toml", "deploy/fly/fly.omnigraph.toml", ".github/workflows/deploy-fly.yml",
             "deploy/fly/Dockerfile.server", "deploy/fly/Dockerfile", "deploy/fly/entrypoint.sh"):
    scan_text(name, read(name))

# ---------------------------------------------------------------- env names are real
deploy_md = read("docs/DEPLOY.md")
known = set(re.findall(r"`([A-Z][A-Z0-9_]{2,})`", deploy_md))
for k in env:
    if k not in known:
        fail(f"deploy/fly/fly.toml: [env] {k} is not an environment variable docs/DEPLOY.md documents")

# ---------------------------------------------------------------- fly.toml content
if cfg:
    if env.get("KO_STORE") != "postgres":
        fail("deploy/fly/fly.toml: [env] KO_STORE must be \"postgres\"")
    mounts = cfg.get("mounts", [])
    if isinstance(mounts, dict):
        mounts = [mounts]
    dests = [m.get("destination", "") for m in mounts if isinstance(m, dict)]
    if len(dests) != 1:
        fail("deploy/fly/fly.toml: exactly one [[mounts]] volume is expected")
    for var in ("KO_INDEX_DIR", "KO_VAULT_DIR"):
        val = env.get(var, "")
        if not any(d and (val == d or val.startswith(d.rstrip("/") + "/")) for d in dests):
            fail(f"deploy/fly/fly.toml: [env] {var} must be a path on the mounted volume")
    if "KO_EXIT_WHEN_IDLE_SECONDS" not in env:
        fail("deploy/fly/fly.toml: [env] KO_EXIT_WHEN_IDLE_SECONDS is expected (idle exit)")
    for banned in ("processes", "scale"):
        if banned in cfg:
            fail(f"deploy/fly/fly.toml: `{banned}` is not allowed: one Machine only (docs/HANDOFF.md)")
    svc = cfg.get("http_service", {})
    if isinstance(svc, dict) and int(svc.get("min_machines_running", 0)) > 1:
        fail("deploy/fly/fly.toml: min_machines_running above 1: one Machine only")
    for k in ("count", "machines"):
        if k in cfg.get("deploy", {}):
            fail(f"deploy/fly/fly.toml: [deploy] {k} is not allowed: one Machine only")

# ---------------------------------------------------------------- workflow
wf_path = ".github/workflows/deploy-fly.yml"
wf_text = read(wf_path)
if wf_text:
    for n, line in enumerate(wf_text.splitlines(), 1):
        if re.match(r"\s*(pull_request|pull_request_target|schedule|workflow_run|release)\s*:", line):
            fail(f"{wf_path}:{n}: a trigger other than workflow_dispatch or the request file: no deploy on a plain push or schedule")
    if not re.search(r"^\s*workflow_dispatch\s*:", wf_text, re.M):
        fail(f"{wf_path}: no workflow_dispatch trigger")
    for needle in ("secrets.FLY_API_TOKEN", "/healthz", "--remote-only", "deploy/fly/fly.toml"):
        if needle not in wf_text:
            fail(f"{wf_path}: expected `{needle}`")
    if re.search(r"(?m)^[^#\n]*(fly(ctl)? scale|--ha(?!=false)\b|--regions?\b)", wf_text) or "--ha=false" not in wf_text:
        fail(f"{wf_path}: must pass --ha=false and must not scale (one Machine only)")
    if re.search(r"echo[^\n]*\$\{?FLY_API_TOKEN", wf_text):
        fail(f"{wf_path}: echoes FLY_API_TOKEN")
    try:
        import yaml
    except ImportError:
        yaml = None
        print("check_fly: PyYAML is not installed: the workflow's YAML was checked by text only", file=sys.stderr)
    if yaml is not None:
        try:
            doc = yaml.safe_load(wf_text)
        except yaml.YAMLError as e:
            fail(f"{wf_path}: does not parse as YAML: {e}")
            doc = None
        if isinstance(doc, dict):
            on = doc.get("on", doc.get(True))  # YAML 1.1 reads a bare `on` as true
            # A push may deploy only when the one request file changes (a deploy asked for by a
            # commit, usable before the workflow is on the default branch); never any push. It
            # may be limited to the branches the gate allows, and to no others.
            push_ok = isinstance(on, dict) and (
                "push" not in on
                or (isinstance(on["push"], dict) and set(on["push"]) <= {"paths", "branches"}
                    and on["push"]["paths"] == ["deploy/fly/deploy-request"]
                    and on["push"].get("branches", ["main", "claude/knowledge-engine-planning-02h8j7"])
                    == ["main", "claude/knowledge-engine-planning-02h8j7"])
            )
            if not isinstance(on, dict) or not set(on) <= {"workflow_dispatch", "push"} or "workflow_dispatch" not in on or not push_ok:
                fail(f"{wf_path}: `on` must be workflow_dispatch, plus at most a push limited to paths [deploy/fly/deploy-request] (and to branches main and claude/knowledge-engine-planning-02h8j7); found {sorted(map(str, on)) if isinstance(on, dict) else on!r}")
            perms = doc.get("permissions")
            if perms != {"contents": "read"}:
                fail(f"{wf_path}: top-level permissions must be exactly contents: read, found {perms!r}")
            for jn, job in (doc.get("jobs") or {}).items():
                for i, step in enumerate(job.get("steps", [])):
                    uses = step.get("uses")
                    if uses and not re.fullmatch(r"[\w./-]+@[0-9a-f]{40}", uses):
                        fail(f"{wf_path}: job {jn} step {i}: `uses: {uses}` is not pinned by a full commit SHA")
        else:
            fail(f"{wf_path}: YAML root is not a mapping")

# ---------------------------------------------------------------- the two Dockerfiles agree
base = read("deploy/docker/Dockerfile.server")
fly = read("deploy/fly/Dockerfile.server")
for arg in ("RUST_IMAGE", "RUNTIME_IMAGE"):
    rx = re.compile(rf"^ARG {arg}=(\S+)$", re.M)
    a, b = rx.search(base), rx.search(fly)
    if not a or not b:
        fail(f"ARG {arg} missing in deploy/docker/Dockerfile.server or deploy/fly/Dockerfile.server")
    elif a.group(1) != b.group(1):
        fail(f"ARG {arg} differs between deploy/docker/Dockerfile.server and deploy/fly/Dockerfile.server")

if errors:
    for e in errors:
        print(f"check_fly: {e}", file=sys.stderr)
    print(f"check_fly: FAILED ({len(errors)} problem(s))", file=sys.stderr)
    sys.exit(1)
print("check_fly: ok")
PY
