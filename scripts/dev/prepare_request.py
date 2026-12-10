#!/usr/bin/env python3
"""Validate a change request and write it to files.

Reads KO_REQUEST_ID, KO_REQUEST_TITLE, KO_REQUEST_DESCRIPTION and KO_REQUEST_ROUTE from the
environment (the workflow passes the dispatch inputs there and nowhere else) and writes
`title.txt`, `description.md`, `route.txt` and `request_id.txt` into the directory named by
the single argument. Exit 0 on success, 1 when the request is refused.
"""
import os
import pathlib
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from common import (MAX_DESCRIPTION, MAX_ROUTE, MAX_TITLE, Refused, clean_line,
                    clean_text, valid_request_id)


def prepare(env, out):
    request_id = env.get("KO_REQUEST_ID", "")
    if not valid_request_id(request_id):
        raise Refused("invalid_request", "request_id is not a change request id")
    title = clean_line(env.get("KO_REQUEST_TITLE", ""))
    description = clean_text(env.get("KO_REQUEST_DESCRIPTION", ""))
    route = clean_line(env.get("KO_REQUEST_ROUTE", ""))
    if not title:
        raise Refused("invalid_request", "the title is empty")
    if len(title) > MAX_TITLE:
        raise Refused("invalid_request", "the title is too long")
    if not description:
        raise Refused("invalid_request", "the description is empty")
    if len(description) > MAX_DESCRIPTION:
        raise Refused("invalid_request", "the description is too long")
    if len(route) > MAX_ROUTE:
        raise Refused("invalid_request", "the route is too long")
    out = pathlib.Path(out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "request_id.txt").write_text(request_id + "\n", encoding="utf-8")
    (out / "title.txt").write_text(title + "\n", encoding="utf-8")
    (out / "description.md").write_text(description + "\n", encoding="utf-8")
    (out / "route.txt").write_text(route + "\n", encoding="utf-8")


def main(argv):
    if len(argv) != 2:
        print("usage: prepare_request.py OUT_DIR", file=sys.stderr)
        return 2
    try:
        prepare(os.environ, argv[1])
    except Refused as e:
        print(f"::error::change request refused: {e}")
        reason = pathlib.Path(argv[1]).parent / "reason.txt"
        try:
            reason.write_text(e.reason + "\n", encoding="utf-8")
        except OSError:
            pass
        return 1
    print("change request validated")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
