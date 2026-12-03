"""Work-item data model: config, items, done records, status derivation, doctor."""
from __future__ import annotations

import re
import shlex
import tomllib
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path

from .started import read_started
from .util import EXIT_PROBLEM, AdlcError, ID_RE, glob_problem, parse_time

KINDS = ("code", "spike", "fix", "docs", "tooling")
STATUSES = ("blocked", "ready", "claimed", "landed")

ITEM_KEYS = {"id": str, "title": str, "spec": str, "wave": str, "kind": str,
             "depends_on": list, "owns": list, "crates": list, "harness": str}
OPTIONAL_ITEM_KEYS = {"verify": list}  # extra commands run by `adlc verify`, after the cargo steps
DONE_REQUIRED = {"id": str, "commit": str, "landed_at": str, "agent": str}
DONE_OPTIONAL = {"tests_passed": int, "notes": str}
CONFIG_KEYS = {"claims_ref", "remote", "lease_minutes", "shared_paths", "harness"}


@dataclass(frozen=True)
class Config:
    claims_ref: str = "refs/heads/adlc/claims"
    remote: str = "origin"
    lease_minutes: int = 240
    shared_paths: tuple[str, ...] = ()
    harness: dict = field(default_factory=dict)


@dataclass(frozen=True)
class Item:
    id: str
    title: str
    spec: str
    wave: str
    kind: str
    depends_on: tuple[str, ...]
    owns: tuple[str, ...]
    crates: tuple[str, ...]
    harness: str
    verify: tuple[str, ...] = ()

    def to_dict(self) -> dict:
        return {"id": self.id, "title": self.title, "spec": self.spec, "wave": self.wave,
                "kind": self.kind, "depends_on": list(self.depends_on), "owns": list(self.owns),
                "crates": list(self.crates), "harness": self.harness, "verify": list(self.verify)}


def wave_key(wave: str) -> tuple:
    """Numeric waves first in numeric order (4 < 4b < 5), then anything else by text."""
    m = re.match(r"^(\d+)(.*)$", wave)
    if m:
        return (0, int(m.group(1)), m.group(2))
    return (1, 0, wave)


def item_sort_key(item: Item) -> tuple:
    return (wave_key(item.wave), item.id)


# ---- reading ---------------------------------------------------------------

def _read_toml(path: Path) -> tuple[dict | None, str | None]:
    try:
        return tomllib.loads(path.read_text(encoding="utf-8")), None
    except (OSError, UnicodeDecodeError) as exc:
        return None, f"cannot read: {exc}"
    except tomllib.TOMLDecodeError as exc:
        return None, f"invalid TOML: {exc}"


def _is_str_list(v: object) -> bool:
    return isinstance(v, list) and all(isinstance(x, str) for x in v)


def check_config(raw: dict) -> list[str]:
    problems: list[str] = []
    for key in raw:
        if key not in CONFIG_KEYS:
            problems.append(f"unknown key {key!r}")
    ref = raw.get("claims_ref", "refs/heads/adlc/claims")
    if not isinstance(ref, str) or not ref.startswith("refs/") or ref.endswith("/") or ".." in ref \
            or any(c.isspace() for c in ref):
        problems.append("claims_ref must be a full ref name such as refs/heads/adlc/claims")
    remote = raw.get("remote", "origin")
    if not isinstance(remote, str) or not remote or remote.startswith("-") or any(c.isspace() for c in remote):
        problems.append("remote must be a non-empty remote name")
    lease = raw.get("lease_minutes", 240)
    if isinstance(lease, bool) or not isinstance(lease, int) or lease <= 0:
        problems.append("lease_minutes must be a positive integer")
    shared = raw.get("shared_paths", [])
    if not _is_str_list(shared):
        problems.append("shared_paths must be a list of strings")
    else:
        for g in shared:
            p = glob_problem(g)
            if p:
                problems.append(f"shared_paths: {p}")
    harness = raw.get("harness", {})
    if not isinstance(harness, dict):
        problems.append("harness must be a table of profiles")
    else:
        for name, prof in harness.items():
            if not isinstance(prof, dict):
                problems.append(f"harness.{name} must be a table")
                continue
            if not isinstance(prof.get("command"), str) or not prof.get("command"):
                problems.append(f"harness.{name}: missing command")
            if not isinstance(prof.get("model_tier"), str) or not prof.get("model_tier"):
                problems.append(f"harness.{name}: missing model_tier")
    return problems


def load_config_checked(root: Path) -> tuple[Config | None, list[str]]:
    path = root / "work" / "config.toml"
    if not path.is_file():
        return None, ["work/config.toml: missing"]
    raw, err = _read_toml(path)
    if raw is None:
        return None, [f"work/config.toml: {err}"]
    problems = [f"work/config.toml: {p}" for p in check_config(raw)]
    if problems:
        return None, problems
    cfg = Config(
        claims_ref=raw.get("claims_ref", "refs/heads/adlc/claims"),
        remote=raw.get("remote", "origin"),
        lease_minutes=raw.get("lease_minutes", 240),
        shared_paths=tuple(raw.get("shared_paths", [])),
        harness=dict(raw.get("harness", {})),
    )
    return cfg, []


def _check_item(raw: dict, stem: str) -> list[str]:
    problems: list[str] = []
    for key in raw:
        if key not in ITEM_KEYS and key not in OPTIONAL_ITEM_KEYS:
            problems.append(f"unknown key {key!r}")
    for key, typ in ITEM_KEYS.items():
        if key not in raw:
            problems.append(f"missing required key {key!r}")
            continue
        v = raw[key]
        if typ is list:
            if not _is_str_list(v):
                problems.append(f"{key} must be a list of strings")
        elif not isinstance(v, str) or not v.strip():
            problems.append(f"{key} must be a non-empty string")
    if isinstance(raw.get("id"), str):
        if not ID_RE.match(raw["id"]):
            problems.append(f"id {raw['id']!r} must use letters, digits and underscore only")
        elif raw["id"] != stem:
            problems.append(f"id {raw['id']!r} does not match file name {stem}.toml")
    if isinstance(raw.get("kind"), str) and raw["kind"] not in KINDS:
        problems.append(f"kind {raw['kind']!r} must be one of {', '.join(KINDS)}")
    spec = raw.get("spec")
    if isinstance(spec, str) and spec.strip():
        if spec.startswith("/") or ".." in spec.split("/"):
            problems.append(f"spec path {spec!r} must be relative to the repository root")
    if _is_str_list(raw.get("depends_on")):
        for dep in raw["depends_on"]:
            if not ID_RE.match(dep):
                problems.append(f"depends_on entry {dep!r} is not a valid id")
    if _is_str_list(raw.get("owns")):
        if not raw["owns"]:
            problems.append("owns must list at least one path or glob")
        for g in raw["owns"]:
            p = glob_problem(g)
            if p:
                problems.append(f"owns: {p}")
    if "verify" in raw:
        if not _is_str_list(raw["verify"]):
            problems.append("verify must be a list of strings")
        else:
            for cmd in raw["verify"]:
                try:
                    parts = shlex.split(cmd)
                except ValueError as exc:
                    problems.append(f"verify entry {cmd!r} does not parse: {exc}")
                    continue
                if not parts:
                    problems.append("verify entries must not be blank")
    return problems


def load_items(root: Path) -> tuple[dict[str, Item], list[str]]:
    items: dict[str, Item] = {}
    problems: list[str] = []
    d = root / "work" / "items"
    for path in sorted(d.glob("*.toml")) if d.is_dir() else []:
        rel = path.relative_to(root).as_posix()
        raw, err = _read_toml(path)
        if raw is None:
            problems.append(f"{rel}: {err}")
            continue
        errs = _check_item(raw, path.stem)
        if errs:
            problems.extend(f"{rel}: {e}" for e in errs)
            continue
        items[raw["id"]] = Item(
            id=raw["id"], title=raw["title"], spec=raw["spec"], wave=raw["wave"], kind=raw["kind"],
            depends_on=tuple(raw["depends_on"]), owns=tuple(raw["owns"]), crates=tuple(raw["crates"]),
            harness=raw["harness"], verify=tuple(raw.get("verify", [])))
    return items, problems


def load_done(root: Path) -> tuple[dict[str, dict], list[str]]:
    done: dict[str, dict] = {}
    problems: list[str] = []
    d = root / "work" / "done"
    for path in sorted(d.glob("*.toml")) if d.is_dir() else []:
        rel = path.relative_to(root).as_posix()
        raw, err = _read_toml(path)
        if raw is None:
            problems.append(f"{rel}: {err}")
            continue
        errs: list[str] = []
        for key in raw:
            if key not in DONE_REQUIRED and key not in DONE_OPTIONAL:
                errs.append(f"unknown key {key!r}")
        for key, typ in DONE_REQUIRED.items():
            if not isinstance(raw.get(key), typ) or not raw.get(key):
                errs.append(f"missing or invalid key {key!r}")
        for key, typ in DONE_OPTIONAL.items():
            if key in raw and (isinstance(raw[key], bool) or not isinstance(raw[key], typ)):
                errs.append(f"{key} has the wrong type")
        if isinstance(raw.get("id"), str) and raw["id"] != path.stem:
            errs.append(f"id {raw['id']!r} does not match file name {path.stem}.toml")
        if isinstance(raw.get("landed_at"), str):
            try:
                parse_time(raw["landed_at"])
            except ValueError as exc:
                errs.append(f"landed_at: {exc}")
        if errs:
            problems.extend(f"{rel}: {e}" for e in errs)
            continue
        done[raw["id"]] = raw
    return done, problems


@dataclass
class World:
    root: Path
    config: Config
    items: dict[str, Item]
    done: dict[str, dict]


def load_world(root: Path, lenient: bool = False) -> World:
    """Load everything, failing with the list of problems when any file is invalid.

    `lenient` skips invalid item and done files (only the config must be valid), for commands
    about one item that should not be blocked by someone else's broken file.
    """
    cfg, problems = load_config_checked(root)
    items, p2 = load_items(root)
    done, p3 = load_done(root)
    problems = problems + ([] if lenient and cfg is not None else p2 + p3)
    if problems or cfg is None:
        raise AdlcError("work files are invalid (run `scripts/adlc doctor`):\n" + "\n".join(problems[:20]),
                        EXIT_PROBLEM)
    return World(root, cfg, items, done)


def require_item(world: World, item_id: str) -> Item:
    from .util import EXIT_USAGE
    item = world.items.get(item_id)
    if item is None:
        raise AdlcError(f"unknown item {item_id!r} (or its work/items file is invalid; run `scripts/adlc doctor`)",
                        EXIT_USAGE)
    return item


# ---- status ---------------------------------------------------------------

def derive_status(items: dict[str, Item], done_ids, claims: dict, now: datetime) -> dict[str, str]:
    """landed > claimed (unexpired claim) > ready (all dependencies landed) > blocked."""
    out: dict[str, str] = {}
    for item_id, item in items.items():
        if item_id in done_ids:
            out[item_id] = "landed"
            continue
        claim = claims.get(item_id)
        if claim is not None and not claim.expired(now):
            out[item_id] = "claimed"
        elif all(dep in done_ids for dep in item.depends_on):
            out[item_id] = "ready"
        else:
            out[item_id] = "blocked"
    return out


# ---- doctor ---------------------------------------------------------------

def _cycles(items: dict[str, Item]) -> list[list[str]]:
    """Strongly connected components with a cycle (iterative Tarjan), ids sorted."""
    index: dict[str, int] = {}
    low: dict[str, int] = {}
    on: set[str] = set()
    stack: list[str] = []
    result: list[list[str]] = []
    counter = 0
    for start in sorted(items):
        if start in index:
            continue
        work = [(start, iter(sorted(d for d in items[start].depends_on if d in items)))]
        index[start] = low[start] = counter
        counter += 1
        stack.append(start)
        on.add(start)
        while work:
            node, it = work[-1]
            advanced = False
            for nxt in it:
                if nxt not in index:
                    index[nxt] = low[nxt] = counter
                    counter += 1
                    stack.append(nxt)
                    on.add(nxt)
                    work.append((nxt, iter(sorted(d for d in items[nxt].depends_on if d in items))))
                    advanced = True
                    break
                if nxt in on:
                    low[node] = min(low[node], index[nxt])
            if advanced:
                continue
            work.pop()
            if work:
                parent = work[-1][0]
                low[parent] = min(low[parent], low[node])
            if low[node] == index[node]:
                comp = []
                while True:
                    n = stack.pop()
                    on.discard(n)
                    comp.append(n)
                    if n == node:
                        break
                if len(comp) > 1 or node in items[node].depends_on:
                    result.append(sorted(comp))
    return sorted(result)


def doctor(root: Path) -> tuple[list[str], int, int]:
    """Return (problems, item count, done-record count)."""
    cfg, problems = load_config_checked(root)
    items, p2 = load_items(root)
    done, p3 = load_done(root)
    problems = problems + p2 + p3
    for item in items.values():
        rel = f"work/items/{item.id}.toml"
        if not (root / item.spec).is_file():
            problems.append(f"{rel}: spec file {item.spec} does not exist")
        for dep in item.depends_on:
            if dep == item.id:
                problems.append(f"{rel}: depends on itself")
            elif dep not in items:
                problems.append(f"{rel}: dependency {dep} is not an item")
        if cfg is not None and item.harness not in cfg.harness:
            problems.append(f"{rel}: harness {item.harness!r} is not defined in work/config.toml")
    for comp in _cycles(items):
        problems.append("dependency cycle among: " + ", ".join(comp))
    for done_id in done:
        if done_id not in items:
            problems.append(f"work/done/{done_id}.toml: refers to unknown item {done_id}")
    started, started_problems = read_started(root)
    problems += started_problems
    for started_id in started:
        if started_id not in items:
            problems.append(f"work/started/{started_id}.toml: refers to unknown item {started_id}")
    return problems, len(items), len(done)
