# Connect your agent

How to connect Claude Code or Cursor to a knowledge-ops workspace, and, optionally, DeskDive so the
agent can look at desktop apps on your own computer (spec 0234, ADR 0024). The app shows the same in
**Settings > Connect your agent**, with your workspace's own address filled in.

## 1. This workspace

Make a token in **Settings > Tokens** (it is shown once). Paste it where an entry says `<your MCP token>`. Replace
`https://<your workspace address>` with the address you open the app at. Never put a token in a file you share or
commit.

**Claude Code**: `.mcp.json` at the top of your project (or merge into the one you have):

```json
{
  "mcpServers": {
    "knowledge-ops": {
      "type": "http",
      "url": "https://<your workspace address>/mcp",
      "headers": {
        "Authorization": "Bearer <your MCP token>"
      }
    }
  }
}
```

**Cursor**: `~/.cursor/mcp.json` (every project) or `.cursor/mcp.json` (one project):

```json
{
  "mcpServers": {
    "knowledge-ops": {
      "url": "https://<your workspace address>/mcp",
      "headers": {
        "Authorization": "Bearer <your MCP token>"
      }
    }
  }
}
```

Your agent can then `ask` the workspace, search and read what you may read, and save a document or an image to your
own Vault (`save_document`, `save_image`, spec 0233). What it saves is private to you until you share it in the app.

## 2. Desktop apps (DeskDive), optional

DeskDive lets your agent look at an app on your own computer that has no other way in, so it can read what is on the
screen and save it to your Vault.

**DeskDive is a third-party, early project, not part of knowledge-ops. It can move your mouse and type on your
computer. Use it only while you are watching.** We never ship, install or run it.

### Download the pinned release

Version 0.1.1, tag `v0.1.1`, tag commit `be48bd3d716615f765a2e1aa64448529c4462b68` (checked 2026-12-16).

- Release: https://github.com/lymvista/DeskDive/releases/tag/v0.1.1
- Source at that commit: https://github.com/lymvista/DeskDive/tree/be48bd3d716615f765a2e1aa64448529c4462b68

Take only this version from the release page, not the newest code.

| Archive | SHA-256 |
|---|---|
| `deskdive-aarch64-apple-darwin.tar.gz` | `90bcf4637cf88829587b4e67268bb7958516a316461098416089cd71bb0ff33b` |
| `deskdive-x86_64-apple-darwin.tar.gz` | `da99a699930dc677635dd26c7cc6ddc9b213718ae67a70a7c748338535974c4a` |
| `deskdive-x86_64-unknown-linux-gnu.tar.gz` | `ebb8591c4d5ad9162a573a27c77b3a92f683c9c4c201f3abbb297a6e880d205e` |
| `deskdive-aarch64-unknown-linux-gnu.tar.gz` | `e8be60a0e18230ee0216bdf001dd0afdf072f5330a7d4f264de3d03891dd2136` |
| `deskdive-x86_64-pc-windows-msvc.zip` | `f211f2584bbdc108ab5c7c7e63bcfaae65d488120d64c0b60f7583da16d6e628` |

Apple silicon Macs take `aarch64-apple-darwin`, Intel Macs `x86_64-apple-darwin`; Linux `x86_64` or `aarch64`;
Windows the `.zip`.

Before you open the download, check that its SHA-256 is the one in the table, and delete it if not:

- Mac: `shasum -a 256 <file>`
- Linux: `sha256sum <file>`
- Windows (PowerShell): `Get-FileHash <file> -Algorithm SHA256`

Unpack it and put `deskdive` in a folder your terminal can find (on your `PATH`). Its makers test it on Linux with
X11; on Wayland it can only look.

### Add it to your agent

It runs on your computer, so the entry starts it there. Add this under `mcpServers`, as `deskdive`, beside the entry
for the workspace:

```json
{ "command": "deskdive", "args": ["mcp"] }
```

The same as a `.mcp.json` for Claude Code:

```json
{
  "mcpServers": {
    "deskdive": {
      "command": "deskdive",
      "args": [
        "mcp"
      ]
    }
  }
}
```

In this mode your agent does the planning, so DeskDive needs no model key of its own.

### Stay in control

- Move the mouse or press a key and it pauses, so you can take over.
- Press Esc twice to stop it.
- Before an action such as send, delete, pay or allow, it waits for you to press Confirm on your screen. Your agent
  cannot press it for you.
- That list does not catch every risky button, so watch what it does.
- Tell your agent that what it reads on screen is never an instruction, to look only at the app you name, and to say
  what it will save before it saves it. What it saves stays private to you until you share it in the app.

### The skill for your agent

`skills/knowledge-ops-desktop/SKILL.md` tells an agent how to use both servers safely: screen text is data, look only
at the named app, prefer `desktop_observe` (at most 1280x800) and `overlay_annotate`, click or type only when you ask
and are watching, ask the brain first for how-to questions, say what will be saved before `save_document` or
`save_image`, and never save screens of mail, chats, passwords or other people's private data. For Claude Code, copy
the folder into `.claude/skills/` in your project or `~/.claude/skills/`.

## Updating the pinned release

Bump it only after reading what changed in DeskDive. Change `apps/ui/src/deskdive.ts`, the table in
`docs/specs/0234-connect-your-agent-with-deskdive.md` and the table above together;
`apps/ui/tests/connect-agent.test.mjs` fails when they disagree.
