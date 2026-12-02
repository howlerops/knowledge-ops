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
from .lane import allowed_globs, changed_files, default_base, resolve_base_ref, violations
from .model import (STATUSES, World, derive_status, doctor, item_sort_key, load_world, require_item)
from .util import (EXIT_GIT, EXIT_OK, EXIT_PROBLEM, EXIT_REFUSED, EXIT_USAGE, AdlcError, check_id,
                   format_time, parse_time, utcnow)
from .verify import run_cargo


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
    sys.stdout.write(claim.to_toml())
    return EXIT_OK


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


def _lane(args, world: World, quiet: bool = False) -> tuple[int, str]:
    item = require_item(world, check_id(args.id))
    root = world.root
    if args.base:
        base = resolve_base_ref(root, args.base)
    else:
        base = default_base(root, world.config, item.id, offline=getattr(args, "offline", False))
    files = changed_files(root, base)
    globs = allowed_globs(item, world.config)
    bad = set(violations(files, globs))
    _out(f"lane {item.id}: {len(files)} changed file(s) since {base[:12]}")
    for f in files:
        _out(f"  {'OUTSIDE' if f in bad else 'ok     '} {f}")
    if bad:
        _out(f"lane {item.id}: FAILED, {len(bad)} file(s) outside the lane (owns + shared paths):")
        for f in sorted(bad):
            _out(f"  outside lane: {f}")
        return EXIT_PROBLEM, base
    _out(f"lane {item.id}: ok")
    return EXIT_OK, base


def cmd_lane(args) -> int:
    return _lane(args, _world(args, lenient=True))[0]


def cmd_verify(args) -> int:
    world = _world(args, lenient=True)
    item = require_item(world, check_id(args.id))
    code, _ = _lane(args, world)
    if code != EXIT_OK:
        return code
    if args.no_cargo:
        _out(f"verify {item.id}: lane ok (cargo skipped)")
        return EXIT_OK
    if not item.crates:
        _out(f"verify {item.id}: lane ok (no crates to verify)")
        return EXIT_OK
    ok, tests, report = run_cargo(world.root, item.crates)
    for line in report:
        _out(line)
    if not ok:
        _out(f"verify {item.id}: FAILED")
        return EXIT_PROBLEM
    _out(f"verify {item.id}: ok, {tests} tests passed across {len(item.crates)} crate(s)")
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
                        help="compare against merge-base(REF, HEAD); default: the claim's base, else the "
                             "merge-base with the default branch")
        sp.add_argument("--offline", action="store_true", help="do not fetch the claims ref to find the base")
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
