#!/usr/bin/env python3
"""Hand the preview to the app (docs/specs/0222 rule 13).

usage: deliver.py PREVIEW_DIR RESULT_JSON

PREVIEW_DIR  bundle.zip, before.png and after.png from the preview job's artifact (made by code
             the agent wrote, so checked here before anything is sent)
RESULT_JSON  result.json from the report job

Checks sizes and the PNG magic bytes, computes the canary id (the first 32 hex digits of the
SHA-256 of bundle.zip), sends the bundle (R22), both screenshots (R23), then the same result
again with the canary id (R21, 0100's late canary). Every upload is signed with its path
(0220 C10). Standard library only; settings as scripts/dev/callback.py.

A failure is a warning in the run, never an error: the request keeps its result without a
preview. Exit status 0 unless the arguments are wrong.
"""
import hashlib
import json
import os
import pathlib
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from callback import NotSent, post_result, put_upload
from common import valid_request_id

MAX_BUNDLE = 40 * 1024 * 1024
MAX_PNG = 1024 * 1024
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
ZIP_MAGIC = b"PK\x03\x04"


def canary_id(bundle):
    return hashlib.sha256(bundle).hexdigest()[:32]


def _read(path, limit):
    """The file's bytes, or None when it is missing, not a regular file or too big."""
    p = pathlib.Path(path)
    if p.is_symlink() or not p.is_file() or p.stat().st_size > limit:
        return None
    data = p.read_bytes()
    return data if len(data) <= limit else None


def deliver(preview_dir, result_path, env, sleep=time.sleep, out=sys.stdout):
    """Returns the list of warnings (empty when everything was delivered)."""
    warnings = []
    try:
        result = json.loads(pathlib.Path(result_path).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return ["result.json could not be read, so no preview was sent."]
    if not isinstance(result, dict) or not valid_request_id(result.get("request_id")):
        return ["result.json has no valid request id, so no preview was sent."]
    if result.get("outcome") not in ("opened", "check_failed"):
        return ["No pull request was opened, so there is no preview to send."]
    request_id = result["request_id"]
    iteration = result.get("iteration", 1)
    if not isinstance(iteration, int) or isinstance(iteration, bool) or not 1 <= iteration <= 99:
        return ["result.json has no valid iteration, so no preview was sent."]
    preview = pathlib.Path(preview_dir)
    bundle = _read(preview / "bundle.zip", MAX_BUNDLE)
    if bundle is None or not bundle.startswith(ZIP_MAGIC):
        return ["The preview bundle is missing, too big or not a zip, so no preview was sent."]
    canary = canary_id(bundle)
    try:
        put_upload(env, f"/v1/dev/requests/{request_id}/canary/{canary}", bundle, "application/zip",
                   sleep=sleep, out=out)
        print(f"bundle sent: {canary}", file=out)
        for which in ("before", "after"):
            png = _read(preview / f"{which}.png", MAX_PNG)
            if png is None or not png.startswith(PNG_MAGIC):
                warnings.append(f"The {which} picture is missing, too big or not a PNG, so it was not sent.")
                continue
            _, answer = put_upload(env, f"/v1/dev/requests/{request_id}/iterations/{iteration}/screenshots/{which}",
                                   png, "image/png", sleep=sleep, out=out)
            if answer.get("stale") is True:
                warnings.append(f"The {which} picture is for an older try, so the app did not keep it.")
            else:
                print(f"{which} picture sent", file=out)
        again = dict(result, canary_id=canary)
        post_result(env, again, sleep=sleep, out=out)
        print("the app was told the preview is ready", file=out)
    except NotSent as e:
        warnings.append(f"{e} The request keeps its result without a preview.")
    return warnings


def main(argv):
    if len(argv) != 3:
        print("usage: deliver.py PREVIEW_DIR RESULT_JSON", file=sys.stderr)
        return 2
    for warning in deliver(argv[1], argv[2], os.environ):
        print(f"::warning::{warning}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
