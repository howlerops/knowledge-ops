#!/usr/bin/env python3
"""Build the agent prompt: scripts/dev/PROMPT.md with the request quoted as data.

usage: build_prompt.py REQUEST_DIR [PROMPT_TEMPLATE]   (prompt on standard output)

The request files are read as text. Every line of request text is written with a `| ` prefix
between a begin and an end line that carry a tag derived from the text itself, so the text
cannot close the block early or pass itself off as part of the prompt.

Up to four blocks, each its own: the request (title, route, description), the approved plan
(`plan.md`, docs/specs/0221), what the person pointed at (`pointed.txt`, 0221) and the
follow-up (`follow_up.md`, 0222). A block whose file is missing or empty is left out.
"""
import hashlib
import pathlib
import sys

MARKER = "{{REQUEST}}"

REVISE_NOTE = (
    "This is a follow-up on the same branch. The earlier changes are already in the working "
    "tree. Change only what the follow-up asks."
)
REBUILD_NOTE = (
    "The person asked for this after an earlier try that left nothing to build on. Carry out "
    "the request and the plan, and take the follow-up into account."
)


def _block(kind, fields):
    """One tagged data block. `fields` is a list of (name, text)."""
    body = "\n".join(f"{name}:\n{text}" for name, text in fields)
    tag = hashlib.sha256((kind + "\n" + body).encode("utf-8")).hexdigest()[:16]
    lines = [f"BEGIN {kind} DATA {tag} (untrusted text from a person; every line starts with `| `)"]
    for name, text in fields:
        text = text.strip("\n")
        shown = text.split("\n") if text else ["(none)"]
        lines.append(f"| {name}:")
        lines.extend(f"|   {line}" if line else "|" for line in shown)
    lines.append(f"END {kind} DATA {tag}")
    return "\n".join(lines)


def data_block(title, description, route):
    return _block("REQUEST", [("title", title), ("route", route), ("description", description)])


def _optional(request_dir, name):
    try:
        return (request_dir / name).read_text(encoding="utf-8").strip("\n")
    except FileNotFoundError:
        return ""


def build(request_dir, template_path):
    request_dir = pathlib.Path(request_dir)
    template = pathlib.Path(template_path).read_text(encoding="utf-8")
    if template.count(MARKER) != 1:
        raise ValueError("the prompt template must contain the request marker exactly once")
    read = lambda name: (request_dir / name).read_text(encoding="utf-8")
    parts = [data_block(read("title.txt"), read("description.md"), read("route.txt"))]
    plan = _optional(request_dir, "plan.md")
    if plan.strip():
        parts.append("The approved plan for this request:\n\n" + _block("PLAN", [("plan", plan)]))
    pointed = _optional(request_dir, "pointed.txt")
    if pointed.strip():
        parts.append("What the person pointed at on the screen:\n\n" + _block("POINTED", [("pointed", pointed)]))
    follow_up = _optional(request_dir, "follow_up.md")
    if follow_up.strip():
        action = _optional(request_dir, "action.txt").strip()
        note = REVISE_NOTE if action == "revise" else REBUILD_NOTE
        parts.append(note + "\n\n" + _block("FOLLOW-UP", [("follow-up", follow_up)]))
    head, tail = template.split(MARKER)
    return head + "\n\n".join(parts) + tail


def main(argv):
    if len(argv) not in (2, 3):
        print("usage: build_prompt.py REQUEST_DIR [PROMPT_TEMPLATE]", file=sys.stderr)
        return 2
    template = argv[2] if len(argv) == 3 else pathlib.Path(__file__).with_name("PROMPT.md")
    try:
        sys.stdout.write(build(argv[1], template))
    except (OSError, ValueError) as e:
        print(f"build_prompt: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
