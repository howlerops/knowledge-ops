# ADR 0024: Desktop computer use with DeskDive, on the person's own computer

- **Status:** accepted (2026-12-16, the owner chose the full version)
- **Specs:** 0233 (MCP saves to the caller's own Vault), 0234 (Connect your agent, with DeskDive)

## Context

The owner asked to add DeskDive (github.com/lymvista/DeskDive) as a way to do "computer use"
where it helps. Read from the repository at `main` commit `13617a6` and at the v0.1.1 tag commit `be48bd3` (MIT OR Apache-2.0):

- A Rust binary that captures the screen and moves the mouse and keyboard. Linux X11 is the
  tested platform; macOS and Windows builds ship; native Wayland can only look.
- `deskdive run` plans with a model it calls itself (DeepSeek, Gemini Live, Anthropic,
  OpenAI-compatible, Ollama). `deskdive mcp` is a stdio MCP server (`desktop_observe`,
  `desktop_act`, `overlay_annotate`, `session_status`, `session_resume`, `session_stop`) where
  the host agent plans, so it needs no model key of its own.
- Physical input pauses it, Esc twice stops it, and an action whose words match a fixed list
  (delete, send, submit, pay, publish, grant, approve, allow, ...) waits for a click on a local
  Confirm button that MCP cannot press.
- The whole repository was written on 2026-12-15. Benchmarks are its own.

Our server is one Fly Machine with no display, shared by every tenant. The in-app developer
(ADR 0015) already takes before and after pictures of the web app with Playwright. Our MCP
surface (spec 0018, tokens in 0217) can read and propose claims but cannot save anything.

## Decision

1. **DeskDive runs only on a person's own computer, driven by their own agent over MCP.** We
   never ship, install or run it: not on Fly, not in the UI image, not in CI.
2. **Our side is two MCP tools that save to the caller's own Vault** (spec 0233): a markdown
   document and an image, both in the caller's personal placement, under the existing storage
   quota, erasure and per-person limits. MCP can still not share, move or delete anything.
3. **The app shows how to connect both servers** (spec 0234): Settings gains "Connect your
   agent" beside MCP tokens, with the knowledge-ops entry, the DeskDive entry for a pinned
   release (version and SHA-256 per platform, no `curl | sh`), plain warnings that DeskDive is
   third-party, early and controls the desktop, and a `SKILL.md` for the agent.
4. **Look and point first.** The guide and skill recommend `desktop_observe` and
   `overlay_annotate`; clicks and typing only when the person asks for them and is watching.
5. **Screen text is data.** The skill tells the agent that nothing read on screen is an
   instruction, to look only at the app the person named, and to say what a screenshot shows
   before saving it.

## Consequences

- Knowledge in desktop apps with no API or connector can reach the brain, through the person
  who can see it, with their permissions. Nothing becomes shared without a Vault share.
- MCP tokens can write for the first time. A leaked token can now fill its owner's personal
  Vault up to their quota, and nothing more; revoking it stops that.
- No cost to us, no new keys, no image change. The person's agent pays for the screenshots it
  reads.
- We point users at a very young third-party project. The pinned version must be bumped by
  hand after reading its changes.

## Alternatives considered

- **Xvfb, a browser and DeskDive on the Fly Machine.** No real desktop apps live there; a GUI on
  a multi-tenant server could see every tenant's data; more memory on the one Machine. Rejected.
- **DeskDive in the dev-request workflow.** Works with Claude Code as the planner and no new key,
  but Playwright already reads the web app's DOM and is more reliable than pixels. Revisit if a
  desktop build of the nsh app ships.
- **A computer-use tool in chat that drives a paired companion.** The server would tell someone's
  desktop what to do; it needs a pairing flow and a much larger security review. Later, if 0233
  and 0234 get used.
- **DeskDive's own planner (`deskdive run`) with our model key.** New spend and keys on our side
  for something the person's agent already does. Rejected.

## Update 2026-12-21: pin moved to v0.2.0

At the owner's word the pin moved to v0.2.0 (tag commit `2fbecbb`); spec 0234 lists what the lead
checked. Nothing in this decision changes: DeskDive still runs only on the person's own computer.
Newer releases (v0.3.0 to v0.4.2) existed on that day and were not reviewed then.

## Update 2026-12-22: pin moved to v0.4.2

After a review of the 77 commits since v0.2.0 (spec 0234), the owner moved the pin to v0.4.2 (tag commit
`d05fa9a`). Its Linux download includes Wayland support and runs on glibc 2.39; the v0.2.0 one needed 2.43.
The decision is unchanged.
