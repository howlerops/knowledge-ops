"""A small TOML writer for the flat shapes ADLC stores (read back with tomllib)."""
from __future__ import annotations

import re

_BARE = re.compile(r"^[A-Za-z0-9_-]+$")
_ESC = {'"': '\\"', "\\": "\\\\", "\n": "\\n", "\t": "\\t", "\r": "\\r", "\b": "\\b", "\f": "\\f"}


def _str(s: str) -> str:
    out = []
    for ch in s:
        if ch in _ESC:
            out.append(_ESC[ch])
        elif ord(ch) < 32 or ord(ch) == 127:
            out.append(f"\\u{ord(ch):04x}")
        else:
            out.append(ch)
    return '"' + "".join(out) + '"'


def _key(k: str) -> str:
    return k if _BARE.match(k) else _str(k)


def _val(v: object, key_len: int = 0) -> str:
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, str):
        return _str(v)
    if isinstance(v, (list, tuple)):
        parts = [_val(x) for x in v]
        one = "[" + ", ".join(parts) + "]"
        if key_len + len(one) <= 88:
            return one
        return "[\n" + "".join(f"    {p},\n" for p in parts) + "]"
    raise TypeError(f"unsupported TOML value: {v!r}")


def _table(prefix: str, data: dict, out: list[str]) -> None:
    scalars = {k: v for k, v in data.items() if not isinstance(v, dict)}
    tables = {k: v for k, v in data.items() if isinstance(v, dict)}
    if prefix and (scalars or not tables):
        out.append("")
        out.append(f"[{prefix}]")
    for k, v in scalars.items():
        out.append(f"{_key(k)} = {_val(v, len(_key(k)) + 3)}")
    for k, v in tables.items():
        _table(f"{prefix}.{_key(k)}" if prefix else _key(k), v, out)


def dumps(data: dict) -> str:
    out: list[str] = []
    _table("", data, out)
    return "\n".join(out).lstrip("\n") + "\n"
