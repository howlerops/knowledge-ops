#!/usr/bin/env python3
"""Validate a change request and write it to files.

Reads the dispatch inputs from the environment (the workflow passes them there and nowhere
else): KO_REQUEST_ID, KO_REQUEST_TITLE, KO_REQUEST_DESCRIPTION, KO_REQUEST_ROUTE,
KO_REQUEST_ACTION, KO_REQUEST_LANE, KO_REQUEST_ITERATION, KO_REQUEST_PLAN,
KO_REQUEST_FOLLOW_UP and KO_REQUEST_POINTED (docs/specs/0220 C10). Writes `request_id.txt`,
`title.txt`, `description.md`, `route.txt`, `action.txt`, `lane.txt`, `iteration.txt`,
`plan.md`, `follow_up.md` and `pointed.txt` into the directory named by the single argument.
Scripts read those files, never the inputs. Exit 0 on success, 1 when the request is refused.

An empty action is `build`, an empty lane is `ui` (the narrower one) and an empty iteration is
1, so a request dispatched by hand with only the first four inputs still works.
"""
import os
import pathlib
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from common import (ACTIONS, LANES, MAX_DESCRIPTION, MAX_FOLLOW_UP, MAX_PLAN, MAX_POINTED,
                    MAX_ROUTE, MAX_TITLE, Refused, clean_line, clean_text, valid_iteration,
                    valid_request_id)


def prepare(env, out):
    request_id = env.get("KO_REQUEST_ID", "")
    if not valid_request_id(request_id):
        raise Refused("invalid_request", "request_id is not a change request id")
    action = env.get("KO_REQUEST_ACTION", "") or "build"
    if action not in ACTIONS:
        raise Refused("invalid_request", "action is not build, revise or ready")
    lane = env.get("KO_REQUEST_LANE", "") or "ui"
    if lane not in LANES:
        raise Refused("invalid_request", "lane is not ui or wide")
    iteration = env.get("KO_REQUEST_ITERATION", "") or "1"
    if not valid_iteration(iteration):
        raise Refused("invalid_request", "iteration is not a whole number from 1 to 99")
    title = clean_line(env.get("KO_REQUEST_TITLE", ""))
    description = clean_text(env.get("KO_REQUEST_DESCRIPTION", ""))
    route = clean_line(env.get("KO_REQUEST_ROUTE", ""))
    plan = clean_text(env.get("KO_REQUEST_PLAN", ""))
    follow_up = clean_text(env.get("KO_REQUEST_FOLLOW_UP", ""))
    pointed = clean_line(env.get("KO_REQUEST_POINTED", ""))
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
    if len(plan) > MAX_PLAN:
        raise Refused("invalid_request", "the plan is too long")
    if len(pointed) > MAX_POINTED:
        raise Refused("invalid_request", "what was pointed at is too long")
    if len(follow_up) > MAX_FOLLOW_UP:
        raise Refused("invalid_request", "the follow-up is too long")
    # A revise needs the person's message. A build may carry one when the earlier try left no
    # branch to work on (the server builds again from the start). A ready carries none.
    if not follow_up.strip():
        follow_up = ""
    if action == "revise" and not follow_up:
        raise Refused("invalid_request", "a revise needs a follow-up")
    if action == "ready" and follow_up:
        raise Refused("invalid_request", "a ready carries no follow-up")
    out = pathlib.Path(out)
    out.mkdir(parents=True, exist_ok=True)
    files = {
        "request_id.txt": request_id,
        "title.txt": title,
        "description.md": description,
        "route.txt": route,
        "action.txt": action,
        "lane.txt": lane,
        "iteration.txt": iteration,
        "plan.md": plan,
        "follow_up.md": follow_up,
        "pointed.txt": pointed,
    }
    for name, text in files.items():
        (out / name).write_text(text + "\n", encoding="utf-8")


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
