"""Host-local settings (`~/.config/adlc/host.toml`) and harness availability. SCAFFOLD."""
from __future__ import annotations

import os
import shutil
import tomllib
from dataclasses import dataclass
from pathlib import Path


class HostConfigError(Exception):
    pass


@dataclass(frozen=True)
class HostConfig:
    profiles: tuple[str, ...] | None = None  # None: every profile whose command is on PATH
    max_parallel: int | None = None


def host_config_path() -> Path:
    override = os.environ.get("ADLC_HOST_CONFIG")
    return Path(override) if override else Path.home() / ".config" / "adlc" / "host.toml"


def load_host_config(path: Path | None = None) -> HostConfig:
    path = path or host_config_path()
    try:
        raw = tomllib.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return HostConfig()
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise HostConfigError(f"{path}: {exc}") from exc
    unknown = sorted(set(raw) - {"profiles", "max_parallel"})
    if unknown:
        raise HostConfigError(f"{path}: unknown key(s): {', '.join(unknown)}")
    profiles = raw.get("profiles")
    if profiles is not None and not (isinstance(profiles, list) and all(isinstance(p, str) for p in profiles)):
        raise HostConfigError(f"{path}: profiles must be a list of strings")
    mp = raw.get("max_parallel")
    if mp is not None and not (isinstance(mp, int) and not isinstance(mp, bool) and mp >= 1):
        raise HostConfigError(f"{path}: max_parallel must be a positive integer")
    return HostConfig(tuple(profiles) if profiles is not None else None, mp)


def profile_available(name: str, harness: dict, host: HostConfig) -> tuple[bool, str]:
    """(available, reason if not). A profile is available when the host allows it and its
    command is an executable on PATH."""
    if host.profiles is not None and name not in host.profiles:
        return False, f"profile {name!r} is not enabled in host.toml"
    profile = harness.get(name)
    command = profile.get("command") if isinstance(profile, dict) else None
    if not isinstance(command, str) or not command.strip():
        return False, f"profile {name!r} is not defined in work/config.toml"
    exe = command.split()[0]
    if shutil.which(exe) is None:
        return False, f"command {exe!r} for profile {name!r} is not on PATH"
    return True, ""
