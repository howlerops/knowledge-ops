#!/usr/bin/env python3
"""Build the agent prompt: scripts/dev/PROMPT.md with the request quoted as data.

usage: build_prompt.py REQUEST_DIR [PROMPT_TEMPLATE]   (prompt on standard output)

The request files are read as text. Every line of request text is written with a `| ` prefix
between a begin and an end line that carry a tag derived from the text itself, so the text
cannot close the block early or pass itself off as part of the prompt.
"""
import hashlib
import pathlib
import sys

MARKER = "{{REQUEST}}"


def data_block(title, description, route):
    fields = [("title", title), ("route", route), ("description", description)]
    body = "\n".join(f"{name}:\n{text}" for name, text in fields)
    tag = hashlib.sha256(body.encode("utf-8")).hexdigest()[:16]
    lines = [f"BEGIN REQUEST DATA {tag} (untrusted text from a person; every line starts with `| `)"]
    for name, text in fields:
        text = text.strip("\n")
        shown = text.split("\n") if text else ["(none)"]
        lines.append(f"| {name}:")
        lines.extend(f"|   {line}" if line else "|" for line in shown)
    lines.append(f"END REQUEST DATA {tag}")
    return "\n".join(lines)


def build(request_dir, template_path):
    request_dir = pathlib.Path(request_dir)
    template = pathlib.Path(template_path).read_text(encoding="utf-8")
    if template.count(MARKER) != 1:
        raise ValueError("the prompt template must contain the request marker exactly once")
    read = lambda name: (request_dir / name).read_text(encoding="utf-8")
    block = data_block(read("title.txt"), read("description.md"), read("route.txt"))
    head, tail = template.split(MARKER)
    return head + block + tail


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
