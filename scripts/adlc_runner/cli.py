"""Command line for `scripts/adlc-runner`. SCAFFOLD: unverified against a real host."""
from __future__ import annotations

import argparse
import signal
import sys
from pathlib import Path

from adlc_lib.util import EXIT_USAGE, AdlcError

from .hostcfg import HostConfigError
from .runner import Options, Runner, Runtime


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="adlc-runner", description="Run ready ADLC work items in Herdr panes.")
    p.add_argument("--once", action="store_true", help="process what is ready now, then exit")
    p.add_argument("--agent", metavar="NAME", help="agent name (default: this host's name)")
    p.add_argument("--max-parallel", type=int, metavar="N", help="tasks at once (default: host.toml, else 1)")
    p.add_argument("--workdir", metavar="DIR", help="where worktrees go (default: <repo parent>/worktrees)")
    p.add_argument("--dry-run", action="store_true", help="print what would happen; change nothing")
    p.add_argument("--repo", metavar="DIR", help="repository to serve (default: the current directory's)")
    return p


def main(argv: list[str] | None = None, runtime: Runtime | None = None, out=None, install_signals: bool = True) -> int:
    if sys.version_info < (3, 11):
        print("adlc-runner: Python 3.11 or newer is required", file=sys.stderr)
        return EXIT_USAGE
    args = build_parser().parse_args(argv)
    if args.max_parallel is not None and args.max_parallel < 1:
        print("adlc-runner: --max-parallel must be at least 1", file=sys.stderr)
        return EXIT_USAGE
    opts = Options(repo=Path(args.repo) if args.repo else None, agent=args.agent, max_parallel=args.max_parallel,
                   workdir=Path(args.workdir) if args.workdir else None, once=args.once, dry_run=args.dry_run)
    try:
        runner = Runner(opts, runtime, out=out)
    except (AdlcError, HostConfigError) as exc:
        print(f"adlc-runner: {getattr(exc, 'message', None) or exc}", file=sys.stderr)
        return EXIT_USAGE
    if install_signals:
        signal.signal(signal.SIGTERM, lambda *_: runner.request_stop())
        signal.signal(signal.SIGINT, lambda *_: runner.request_stop())
    try:
        return runner.run()
    except AdlcError as exc:
        print(f"adlc-runner: {exc.message}", file=sys.stderr)
        return exc.code
