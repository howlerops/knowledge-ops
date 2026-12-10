"""Command line front end: `scripts/adlc <command>`."""
from __future__ import annotations

import argparse
import json
import re
import sys
from datetime import datetime
from pathlib import Path

from . import claims as claimlib
from . import ledger as ledgerlib
from . import tomlw
from .brief import render_brief
from .gitx import git, rev_exists, repo_root
from .lane import allowed_globs, changed_files, classify_shared, default_base, resolve_base_ref, violations
from .model import (STATUSES, World, derive_status, doctor, item_sort_key, load_world, require_item)
from .started import head_commit, is_started_record, read_started, remove_started, write_started
from .util import (EXIT_GIT, EXIT_OK, EXIT_PROBLEM, EXIT_REFUSED, EXIT_USAGE, AdlcError, check_id,
                   format_time, parse_time, utcnow)
from .verify import run_cargo, run_commands


_HEX = re.compile(r"^[0-9a-f]{4,}$")


def _now(args) -> datetime:
    if getattr(args, "now", None):
        try:
            return parse_time(args.now)
        except ValueError as exc:
            raise AdlcError(str(exc), EXIT_USAGE) from exc
    return utcnow()


def _agent(args) -> str:
    agent = (args.agent or "").strip()
    if not agent or "\n" in agent or "\r" in agent:
        raise AdlcError("--agent must be a non-empty single-line name", EXIT_USAGE)
    return agent


def _world(args, lenient: bool = False) -> World:
    return load_world(repo_root(args.cwd), lenient)


def _out(text: str = "") -> None:
    print(text)


def _age(since: datetime, now: datetime) -> str:
    secs = max(0, int((now - since).total_seconds()))
    if secs < 3600:
        return f"{secs // 60}m"
    if secs < 86400:
        return f"{secs // 3600}h{(secs % 3600) // 60:02d}m"
    return f"{secs // 86400}d{(secs % 86400) // 3600}h"


def _clean_path(text: str) -> str:
    text = text.strip().rstrip("/")
    return text[2:] if text.startswith("./") else text


# ---- commands --------------------------------------------------------------

def cmd_doctor(args) -> int:
    root = repo_root(args.cwd)
    problems, n_items, n_done = doctor(root)
    if problems:
        for p in problems:
            _out(p)
        return EXIT_PROBLEM
    _out(f"adlc doctor: ok ({n_items} items, {n_done} done records)")
    return EXIT_OK


def _listing(args, world: World):
    now = _now(args)
    claims = claimlib.load_claims(world.root, world.config, args.offline)
    status = derive_status(world.items, set(world.done), claims, now)
    return now, claims, status


def _row(world: World, item, status: str, claims: dict) -> dict:
    row = item.to_dict()
    row["status"] = status
    claim = claims.get(item.id)
    if status == "claimed" and claim is not None:
        row["claim"] = {"agent": claim.agent, "claimed_at": format_time(claim.claimed_at),
                        "expires_at": format_time(claim.expires_at), "base": claim.base}
    if item.id in world.done:
        row["commit"] = world.done[item.id]["commit"]
    return row


def _print_rows(rows: list[dict]) -> None:
    if not rows:
        _out("(no items)")
        return
    for r in rows:
        extra = f"  [{r['claim']['agent']} until {r['claim']['expires_at']}]" if "claim" in r else ""
        _out(f"{r['id']}  {r['status']:<8} wave {r['wave']:<3} {r['kind']:<8} {r['harness']}  {r['title']}{extra}")


def cmd_list(args) -> int:
    world = _world(args)
    now, claims, status = _listing(args, world)
    items = sorted(world.items.values(), key=item_sort_key)
    rows = [_row(world, i, status[i.id], claims) for i in items
            if args.status is None or status[i.id] == args.status]
    if args.json:
        _out(json.dumps(rows, indent=2))
    else:
        _print_rows(rows)
    return EXIT_OK


def cmd_ready(args) -> int:
    world = _world(args)
    now, claims, status = _listing(args, world)
    items = sorted(world.items.values(), key=item_sort_key)
    rows = [_row(world, i, "ready", claims) for i in items if status[i.id] == "ready"]
    if args.json:
        _out(json.dumps(rows, indent=2))
    else:
        _print_rows(rows)
    return EXIT_OK


def cmd_claim(args) -> int:
    item_id = check_id(args.id)
    agent = _agent(args)
    world = _world(args)
    now = _now(args)
    item = require_item(world, item_id)
    if item_id in world.done:
        raise AdlcError(f"{item_id} has already landed", EXIT_REFUSED)
    missing = [d for d in item.depends_on if d not in world.done]
    if missing:
        raise AdlcError(f"{item_id} is not ready: waiting for {', '.join(missing)}", EXIT_REFUSED)
    cfg = world.config
    base = claimlib.resolve_base(world.root, cfg)
    claim = claimlib.claim_item(world.root, cfg, item_id, agent, now, base)
    try:  # the claim stands even if the local start record cannot be written
        write_started(world.root, item_id, agent, now, head_commit(world.root))
    except AdlcError as exc:
        sys.stderr.write(f"adlc: warning: {item_id} is claimed, but no start record was written: "
                         f"{exc.message}\n")
    sys.stdout.write(claim.to_toml())
    return EXIT_OK


def cmd_start(args) -> int:
    item_id = check_id(args.id)
    agent = _agent(args)
    world = _world(args, lenient=True)
    require_item(world, item_id)
    if item_id in world.done:
        raise AdlcError(f"{item_id} has already landed", EXIT_REFUSED)
    rec = write_started(world.root, item_id, agent, _now(args), head_commit(world.root), force=args.force)
    _out(f"started {item_id} as {rec.agent} from {rec.base[:12]} (work/started/{item_id}.toml)")
    return EXIT_OK


def cmd_status(args) -> int:
    world = _world(args, lenient=True)
    now, claims, status = _listing(args, world)
    started, started_problems = read_started(world.root)
    doctor_problems = doctor(world.root)[0]
    counts = {s: sum(1 for v in status.values() if v == s) for s in STATUSES}
    _out(f"adlc status at {format_time(now)}: " + ", ".join(f"{counts[s]} {s}" for s in
                                                          ("landed", "claimed", "ready", "blocked")))
    in_progress = []
    for item_id in sorted(set(started) | {i for i, v in status.items() if v == "claimed"}, key=_id_key):
        if status.get(item_id) == "landed":
            continue  # a stale record; `land` removes it
        claim = claims.get(item_id) if status.get(item_id) == "claimed" else None
        rec = started.get(item_id)
        bits = []
        if claim is not None:
            bits.append(f"claimed by {claim.agent} for {_age(claim.claimed_at, now)}")
        if rec is not None:
            bits.append(f"started here by {rec.agent} for {_age(rec.started_at, now)}")
        in_progress.append(f"  {item_id}  " + "; ".join(bits))
    _out("in progress:" if in_progress else "in progress: (nothing)")
    for line in in_progress:
        _out(line)
    ready = [i for i in sorted(world.items, key=_id_key) if status[i] == "ready"]
    _out(f"ready ({len(ready)}): " + (", ".join(ready) if ready else "none"))
    blocked = [i for i in sorted(world.items, key=_id_key) if status[i] == "blocked"]
    _out(f"blocked ({len(blocked)}):" if blocked else "blocked (0)")
    for i in blocked:
        waits = [d for d in world.items[i].depends_on if d not in world.done]
        _out(f"  {i}  waits for {', '.join(waits)}")
    for problem in started_problems + doctor_problems:
        _out(f"problem: {problem}")
    if doctor_problems:
        _out("run `scripts/adlc doctor` for details")
    return EXIT_OK


def _id_key(item_id: str) -> tuple:
    return (0, int(item_id), "") if item_id.isdigit() else (1, 0, item_id)


def cmd_heartbeat(args) -> int:
    item_id = check_id(args.id)
    world = _world(args)
    claim = claimlib.heartbeat_item(world.root, world.config, item_id, _agent(args), _now(args))
    sys.stdout.write(claim.to_toml())
    return EXIT_OK


def cmd_release(args) -> int:
    item_id = check_id(args.id)
    world = _world(args)
    claim = claimlib.release_item(world.root, world.config, item_id, _agent(args), args.force)
    _out(f"released {item_id} (was held by {claim.agent})")
    return EXIT_OK


def cmd_reap(args) -> int:
    world = _world(args)
    removed = claimlib.reap_claims(world.root, world.config, _now(args))
    if not removed:
        _out("nothing to reap")
    for c in removed:
        state = "unreadable" if c.broken else f"expired {format_time(c.expires_at)}"
        _out(f"reaped {c.id} (agent {c.agent or '?'}, {state})")
    return EXIT_OK


def cmd_brief(args) -> int:
    world = _world(args, lenient=True)
    item = require_item(world, check_id(args.id))
    sys.stdout.write(render_brief(item, world.config))
    return EXIT_OK


def _lane_base(args, world: World, item) -> tuple[str, str]:
    """--base, else the commit recorded when the item was started here, else the claim base or merge-base."""
    if args.base:
        return resolve_base_ref(world.root, args.base), f"--base {args.base}"
    rec = read_started(world.root)[0].get(item.id)
    if rec is not None and rev_exists(world.root, rec.base):
        return rec.base, f"started {_age(rec.started_at, _now(args))} ago"
    base = default_base(world.root, world.config, item.id, offline=getattr(args, "offline", False))
    return base, "claim base or merge-base"


def _active_ids(world: World, args) -> tuple[set[str], str | None]:
    """Items that are started here or hold an unexpired claim, and not landed."""
    active = set(read_started(world.root)[0])
    note = None
    try:
        claims = claimlib.load_claims(world.root, world.config, getattr(args, "offline", False))
    except AdlcError as exc:
        claims = {}
        note = f"claims ref unavailable ({exc.message}); other items are known from start records only"
    now = _now(args)
    active |= {i for i, c in claims.items() if not c.expired(now)}
    return {i for i in active if i in world.items and i not in world.done}, note


def _lane(args, world: World) -> tuple[int, str]:
    item = require_item(world, check_id(args.id))
    root = world.root
    mine = [_clean_path(p) for p in (args.mine or [])]
    owned_only = bool(args.owned_only or mine)
    base, how = _lane_base(args, world, item)
    files = changed_files(root, base)
    globs = allowed_globs(item, world.config)
    _out(f"lane {item.id}: {len(files)} changed file(s) since {base[:12]} ({how})")
    if owned_only:
        active, note = _active_ids(world, args)
        if note:
            _out(f"lane {item.id}: note: {note}")
        others = {o.id: tuple(allowed_globs(o, world.config)) for o in world.items.values() if o.id != item.id}
        rows = classify_shared(files, globs, others, active, mine)
    else:
        bad = set(violations([f for f in files if not is_started_record(f)], globs))
        rows = [(f, "outside" if f in bad else "ok", "") for f in files]
    label = {"ok": "ok     ", "other": "other  ", "outside": "OUTSIDE"}
    for f, kind, detail in rows:
        _out(f"  {label[kind]} {f}" + (f"  ({detail})" if detail else ""))
    outside = sorted(f for f, kind, _ in rows if kind == "outside")
    noted = sum(1 for _, kind, _ in rows if kind == "other")
    if outside:
        _out(f"lane {item.id}: FAILED, {len(outside)} file(s) outside the lane:")
        for f in outside:
            _out(f"  outside lane: {f}")
        return EXIT_PROBLEM, base
    extra = f" ({noted} file(s) belong to other active items: noted, not failed)" if noted else ""
    _out(f"lane {item.id}: ok{extra}")
    return EXIT_OK, base


def cmd_lane(args) -> int:
    return _lane(args, _world(args, lenient=True))[0]


def cmd_verify(args) -> int:
    world = _world(args, lenient=True)
    item = require_item(world, check_id(args.id))
    code, _ = _lane(args, world)
    if code != EXIT_OK:
        return code
    ok = True
    summary: list[str] = []
    if not args.no_cargo and item.crates:
        cargo_ok, tests, report = run_cargo(world.root, item.crates)
        for line in report:
            _out(line)
        ok = ok and cargo_ok
        if cargo_ok:
            summary.append(f"{tests} tests passed across {len(item.crates)} crate(s)")
    if item.verify:
        cmds_ok, passed, report = run_commands(world.root, item.verify)
        for line in report:
            _out(line)
        ok = ok and cmds_ok
        if cmds_ok:
            summary.append(f"{passed} extra command(s) passed")
    if not ok:
        _out(f"verify {item.id}: FAILED")
        return EXIT_PROBLEM
    if not summary:
        _out(f"verify {item.id}: lane ok ({'cargo skipped' if args.no_cargo else 'no crates to verify'})")
        return EXIT_OK
    note = " (cargo skipped)" if args.no_cargo and item.crates else ""
    _out(f"verify {item.id}: ok, " + ", ".join(summary) + note)
    return EXIT_OK


def cmd_land(args) -> int:
    item_id = check_id(args.id)
    agent = _agent(args)
    world = _world(args)
    now = _now(args)
    require_item(world, item_id)
    if item_id in world.done:
        raise AdlcError(f"{item_id} has already landed", EXIT_REFUSED)
    if not rev_exists(world.root, args.commit):
        raise AdlcError(f"--commit {args.commit!r} is not a commit in this repository", EXIT_USAGE)
    if args.tests is not None and args.tests < 0:
        raise AdlcError("--tests must not be negative", EXIT_USAGE)
    cfg = world.config
    held = claimlib.load_claims(world.root, cfg, offline=False).get(item_id)
    if held is not None and not held.expired(now) and held.agent != agent:
        raise AdlcError(f"{item_id} is claimed by {held.agent}, not {agent}", EXIT_REFUSED)
    commit = args.commit
    if not _HEX.match(commit):  # a revision name such as HEAD: record the commit id it points to
        commit = git(world.root, ["rev-parse", "--verify", f"{commit}^{{commit}}"]).stdout.strip()
    record: dict = {"id": item_id, "commit": commit, "landed_at": format_time(now), "agent": agent}
    if args.tests is not None:
        record["tests_passed"] = args.tests
    if args.notes:
        record["notes"] = args.notes
    path = world.root / "work" / "done" / f"{item_id}.toml"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(tomlw.dumps(record), encoding="utf-8")
    _out(f"wrote work/done/{item_id}.toml (not committed)")
    if remove_started(world.root, item_id):
        _out(f"removed work/started/{item_id}.toml")
    if held is not None and held.agent == agent:
        claimlib.release_item(world.root, cfg, item_id, agent)
        _out(f"released claim on {item_id}")
    return EXIT_OK


def cmd_ledger(args) -> int:
    world = _world(args)
    path = world.root / "docs" / "LEDGER.md"
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise AdlcError(f"cannot read docs/LEDGER.md: {exc}") from exc
    try:
        new = ledgerlib.splice(text, ledgerlib.render_block(world))
    except ValueError as exc:
        raise AdlcError(str(exc)) from exc
    if args.check:
        if new != text:
            _out("docs/LEDGER.md is out of date; run `scripts/adlc ledger`")
            return EXIT_PROBLEM
        _out("docs/LEDGER.md is up to date")
        return EXIT_OK
    if new != text:
        path.write_text(new, encoding="utf-8")
        _out("docs/LEDGER.md updated")
    else:
        _out("docs/LEDGER.md already up to date")
    return EXIT_OK


# ---- parser -----------------------------------------------------------------

def build_parser() -> argparse.ArgumentParser:
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--now", help=argparse.SUPPRESS)  # hidden: override the clock (RFC 3339)
    p = argparse.ArgumentParser(prog="adlc", description="Work items, claims, lane checks and the generated ledger.")
    sub = p.add_subparsers(dest="command", required=True, metavar="command")

    def add(name, fn, help_, **kw):
        sp = sub.add_parser(name, parents=[common], help=help_, description=help_)
        sp.set_defaults(fn=fn)
        return sp

    add("doctor", cmd_doctor, "validate every work item, done record and the config")
    sp = add("list", cmd_list, "list items with derived status")
    sp.add_argument("--status", choices=STATUSES)
    sp.add_argument("--json", action="store_true")
    sp.add_argument("--offline", action="store_true", help="do not fetch; use the last fetched claims")
    sp = add("ready", cmd_ready, "list items that are ready (oldest wave, then id)")
    sp.add_argument("--json", action="store_true")
    sp.add_argument("--offline", action="store_true", help="do not fetch; use the last fetched claims")
    sp = add("claim", cmd_claim, "atomically claim an item (exit 3 if taken, landed or not ready)")
    sp.add_argument("id")
    sp.add_argument("--agent", required=True)
    sp = add("start", cmd_start, "record the commit an item is started from (claim does this too)")
    sp.add_argument("id")
    sp.add_argument("--agent", required=True)
    sp.add_argument("--force", action="store_true", help="take over a start record another agent holds")
    sp = add("status", cmd_status, "one screen: counts, what is in progress, ready and blocked items")
    sp.add_argument("--offline", action="store_true", help="do not fetch; use the last fetched claims")
    sp = add("heartbeat", cmd_heartbeat, "extend your claim's lease")
    sp.add_argument("id")
    sp.add_argument("--agent", required=True)
    sp = add("release", cmd_release, "remove a claim (holder only, or --force)")
    sp.add_argument("id")
    sp.add_argument("--agent", required=True)
    sp.add_argument("--force", action="store_true")
    add("reap", cmd_reap, "remove expired claims")
    sp = add("brief", cmd_brief, "print the worker prompt for an item")
    sp.add_argument("id")
    for name, fn, h in (("lane", cmd_lane, "check changed files stay inside the item's lane"),
                        ("verify", cmd_verify, "lane check, then fmt, clippy and tests for the item's crates")):
        sp = add(name, fn, h)
        sp.add_argument("id")
        sp.add_argument("--base", metavar="REF",
                        help="compare against merge-base(REF, HEAD); default: the commit recorded by `start` "
                             "(or the claim's base), else the merge-base with the default branch")
        sp.add_argument("--offline", action="store_true", help="do not fetch the claims ref")
        sp.add_argument("--owned-only", action="store_true",
                        help="shared working tree: files of other active items are noted, not failed")
        sp.add_argument("--mine", metavar="PATH", nargs="+", action="extend",
                        help="paths you changed; they must be inside your lane (implies --owned-only)")
        if name == "verify":
            sp.add_argument("--no-cargo", action="store_true", help="run only the lane check")
    sp = add("land", cmd_land, "write work/done/<id>.toml (not committed) and release the claim")
    sp.add_argument("id")
    sp.add_argument("--commit", required=True, metavar="SHA")
    sp.add_argument("--agent", required=True)
    sp.add_argument("--tests", type=int, metavar="N")
    sp.add_argument("--notes", metavar="TEXT")
    sp = add("ledger", cmd_ledger, "regenerate the table in docs/LEDGER.md")
    sp.add_argument("--check", action="store_true", help="exit 1 if the file is out of date")
    return p


def main(argv: list[str] | None = None, cwd: str | Path | None = None) -> int:
    if sys.version_info < (3, 11):
        print("adlc: Python 3.11 or newer is required", file=sys.stderr)
        return EXIT_USAGE
    args = build_parser().parse_args(argv)
    args.cwd = cwd
    try:
        return args.fn(args)
    except AdlcError as exc:
        sys.stdout.flush()
        print(f"adlc: {exc.message}", file=sys.stderr)
        return exc.code
    except BrokenPipeError:
        return EXIT_OK
