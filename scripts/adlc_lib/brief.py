"""The worker prompt for an item. Deterministic: depends only on committed work files."""
from __future__ import annotations

from .lane import allowed_globs
from .model import Config, Item


def render_brief(item: Item, cfg: Config) -> str:
    profile = cfg.harness.get(item.harness, {})
    lines = [
        f"You are a worker agent for spec {item.id}: {item.title}",
        "",
        "Read AGENTS.md first and follow every rule in it (lane, no state-changing git commands,",
        "public API contract, offline deterministic tests, honest reporting).",
        "Then implement the spec in full:",
        "",
        f"  Spec: {item.spec}",
        f"  Wave: {item.wave}    Kind: {item.kind}",
        f"  Harness profile: {item.harness} (model tier: {profile.get('model_tier', 'unspecified')})",
        f"  Depends on (must already be landed): {', '.join(item.depends_on) if item.depends_on else 'nothing'}",
        "",
        "Files you own (edit only these paths):",
        *[f"  - {g}" for g in item.owns],
        "",
        "Shared paths any item may touch:",
        *([f"  - {g}" for g in cfg.shared_paths] or ["  - (none)"]),
        "",
        "Never edit anything else. If you need a change outside your lane, stop and report it.",
        "",
        "Verify before you report:",
        f"  scripts/adlc lane {item.id}      # every changed file must be inside your lane",
    ]
    if item.crates:
        for crate in item.crates:
            lines += [f"  cargo fmt -p {crate} -- --check",
                      f"  cargo clippy -p {crate} --all-targets -- -D warnings",
                      f"  cargo test -p {crate}"]
        lines.append(f"  scripts/adlc verify {item.id}    # runs the lane check and the commands above")
    else:
        lines.append(f"  scripts/adlc verify {item.id} --no-cargo    # this item has no crate to build")
    lines += [
        "",
        "Final report format:",
        "  1. Files changed (paths).",
        "  2. Public API you exported or changed.",
        "  3. Every deviation from the spec, and why.",
        "  4. New dependencies (name and version), if any.",
        "  5. The tail of the test output, and the number of tests passed.",
        "  Say plainly if anything does not work; never weaken a test to get green.",
        "",
        "Do not commit, and do not write work/done files: the lead lands the work.",
        "",
    ]
    return "\n".join(lines)
