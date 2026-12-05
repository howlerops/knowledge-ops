# 0080: Tenant models through a real proxy

- **Wave:** 35
- **Crates:** none expected (`ko-models`, `ko-api` only if a fault is found: report it first)
- **Depends on:** 0076
- **Plan reference:** `docs/DEPLOY.md` (`KO_TENANT_MODEL_EGRESS`)

## Goal

Spec 0076 added `KO_TENANT_MODEL_EGRESS=proxy`, tested only against a fake proxy in unit
tests, with no successful end-to-end call. Run it through real proxies.

## Files you own

`scripts/real/egress*`. Anything else: report.

## Behaviour

`scripts/real/egress.sh` runs `ko-server` and, through the HTTP API as a tenant admin sets
that tenant's own model provider (OpenAI-compatible, `https://api.z.ai/api/coding/paas/v4`,
model `glm-5.4`, any placeholder key: this machine's outbound proxy adds the real one), then:

1. `proxy` mode with `HTTPS_PROXY` as this machine already has it (a real forward proxy):
   the connection test passes and a real question gets a real answer.
2. `proxy` mode through a local tinyproxy (`apt-get install tinyproxy`) chained to the
   machine's proxy (`upstream`), so the script can read tinyproxy's log: show the `CONNECT`
   line carries the host name, the answer arrives, and nothing went out except through it.
3. With tinyproxy configured to refuse private and link-local destinations (its filter),
   a tenant URL whose name resolves to a private address is refused, and say by which
   layer (our check or the proxy). Also try the cloud metadata address.
4. `direct` mode on this machine (direct egress is not possible here): the connection test
   fails with the message that says so.
5. `NO_PROXY` listing a local OpenAI-compatible stub with `KO_ALLOW_PRIVATE_MODEL_HOSTS=1`:
   dialled directly, not via tinyproxy (its log shows nothing).

Exit non-zero on any failure. Never print a key or environment values.

## Acceptance tests

`scripts/real/egress.sh` run by you, exit 0, full output in the report.

## Out of scope

Proxy authentication. SOCKS.

## What was run (2026-12-05, by the lead)

Items 1, 4 and 5 ran and passed with `scripts/real/egress.sh` on the build machine, whose
outbound proxy is a real forward proxy that adds the provider credential. Item 4 turned out
differently from the text above: this machine can also connect out directly, so `direct`
mode reached the provider without the proxy, which showed in the provider refusing the
placeholder key. That proves direct mode skips the proxy; the "direct egress is not
possible" message was not seen here (it is covered by unit tests only).

Items 2 and 3 were **not run**: a second proxy chained to this machine's would need the
machine's proxy address and credential copied into another program, which is not allowed
here. So there is still no proxy log showing the `CONNECT` line, and no run against a proxy
that refuses private destinations. Run the script behind your own proxy for those.
