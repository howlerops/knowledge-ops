#!/usr/bin/env python3
"""Enforce crate dependency direction (docs/PLAN.md section 9).

- Layering: a crate may only depend on crates in a strictly lower layer.
- Open core: open crates must not depend on closed crates.
"""
import pathlib, re, sys

LAYERS = [
    {"kernel"},
    {"store", "policy", "models", "vault"},
    {"graph", "ontology", "control", "auth", "index", "store-pg", "stt-local"},
    {"belief", "conflict", "packs", "control-pg"},
    {"interview", "answer", "files"},
    {"skills", "connectors", "chat", "voice"},
    {"worker"},
    {"slack"},
    {"api"},
]
CLOSED = {"control", "connectors", "skills", "control-pg", "slack"}
level = {c: i for i, layer in enumerate(LAYERS) for c in layer}
root = pathlib.Path(__file__).resolve().parent.parent
errors = []
for manifest in sorted((root / "crates").glob("*/Cargo.toml")):
    crate = manifest.parent.name
    if crate not in level:
        errors.append(f"{crate}: not assigned to a layer in scripts/check_deps.py")
        continue
    text = manifest.read_text()
    section = re.split(r"^\[dev-dependencies\]", text, flags=re.M)[0]
    for dep in re.findall(r"^ko-([a-z-]+)\s*=", section, flags=re.M):
        if level[dep] >= level[crate]:
            errors.append(f"{crate} -> {dep}: violates layering")
        if crate not in CLOSED and crate not in {"api", "worker", "slack", "control-pg"} and dep in CLOSED:
            errors.append(f"{crate} -> {dep}: open crate depends on closed crate")
if errors:
    print("\n".join(errors)); sys.exit(1)
print("dependency direction ok")
