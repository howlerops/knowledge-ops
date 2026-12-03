"""verify: lane check, then fmt / clippy / test for each crate of the item."""
from __future__ import annotations

import re
import shlex
import shutil
import subprocess
from pathlib import Path

from .util import AdlcError

_PASSED = re.compile(r"test result: \w+\. (\d+) passed")


def cargo_steps(crate: str) -> list[tuple[str, list[str]]]:
    return [("fmt", ["cargo", "fmt", "-p", crate, "--", "--check"]),
            ("clippy", ["cargo", "clippy", "-p", crate, "--all-targets", "--", "-D", "warnings"]),
            ("test", ["cargo", "test", "-p", crate])]


def run_cargo(root: Path, crates: tuple[str, ...]) -> tuple[bool, int, list[str]]:
    """Return (all passed, tests passed, report lines)."""
    if crates and shutil.which("cargo") is None:
        raise AdlcError("cargo is not installed or not on PATH")
    ok = True
    total = 0
    report: list[str] = []
    for crate in crates:
        for name, cmd in cargo_steps(crate):
            proc = subprocess.run(cmd, cwd=str(root), capture_output=True, text=True,
                                  encoding="utf-8", errors="replace")
            out = proc.stdout + proc.stderr
            if proc.returncode == 0:
                n = sum(int(m) for m in _PASSED.findall(out)) if name == "test" else 0
                total += n
                report.append(f"  ok    {crate} {name}" + (f" ({n} tests passed)" if name == "test" else ""))
            else:
                ok = False
                report.append(f"  FAIL  {crate} {name} (exit {proc.returncode})")
                tail = out.strip().splitlines()[-30:]
                report.extend("        " + line for line in tail)
                break  # later steps for this crate add nothing
    return ok, total, report


def run_commands(root: Path, commands: tuple[str, ...]) -> tuple[bool, int, list[str]]:
    """Run an item's extra `verify` commands (no shell; each is split with shlex).

    Every command runs and is reported as ok or FAIL, even after an earlier failure.
    Return (all passed, number passed, report lines).
    """
    ok = True
    passed = 0
    report: list[str] = []
    for cmd in commands:
        try:
            argv = shlex.split(cmd)
            proc = subprocess.run(argv, cwd=str(root), capture_output=True, text=True,
                                  encoding="utf-8", errors="replace")
        except (ValueError, OSError) as exc:
            ok = False
            report.append(f"  FAIL  {cmd} ({exc})")
            continue
        if proc.returncode == 0:
            passed += 1
            report.append(f"  ok    {cmd}")
        else:
            ok = False
            report.append(f"  FAIL  {cmd} (exit {proc.returncode})")
            tail = (proc.stdout + proc.stderr).strip().splitlines()[-30:]
            report.extend("        " + line for line in tail)
    return ok, passed, report
