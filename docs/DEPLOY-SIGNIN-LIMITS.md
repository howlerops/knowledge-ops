# Sign-in limits (spec 0217)

What the server does to stop one client from blocking sign-in for everyone, and the settings that
control it. Nothing here needs setting for the current deploy to keep working; the defaults are safe.
See `docs/specs/0217-sign-in-limits-per-person.md` for the full rules.

## Who counts as "one client"

Every sign-in limit counts per client, not for the whole server.

| Request comes from | The client is |
| --- | --- |
| The Cloudflare Worker, with `KO_EDGE_SECRET` set on both sides | `X-KO-Client-IP`, when `X-KO-Client-IP-Sig` matches |
| The Cloudflare Worker, no secret | `X-KO-Client-IP`, when `Fly-Client-IP` is in Cloudflare's published ranges (`CLOUDFLARE_RANGES` in `crates/api/src/signin.rs`) |
| Anyone else on Fly | `Fly-Client-IP` |
| A local run (not on Fly) | the socket peer |

IPv6 clients are counted per /64. `Fly-Client-IP` is trusted when `FLY_APP_NAME` is set (Fly sets it
on every Machine); `KO_TRUST_FLY_CLIENT_IP=on|off` overrides that.

The Worker always deletes any client-sent `X-KO-Client-IP` and `X-KO-Client-IP-Sig` and sets its own
from `CF-Connecting-IP` (`deploy/cloudflare/src/client-ip.js`; tests: `npm test` in `deploy/cloudflare`).

### Optional: the edge secret

Without a secret the server relies on the range list. Cloudflare can send Worker traffic from
addresses outside its published list; if that happens every visitor through the Worker counts as the
same client. Setting a shared secret removes that risk. To turn it on, use the same random value
(at least 32 characters) in both places, then deploy both:

```sh
cd deploy/cloudflare && npx wrangler secret put KO_EDGE_SECRET
fly secrets set KO_EDGE_SECRET=<the same value> -a knowledge-ops
```

Set the Worker first: with only the server's secret set, Worker requests fall back to
`Fly-Client-IP` (no lock-out, just coarser counting). The server refuses to start with a secret
under 32 characters.

Keeping the range list current: Cloudflare publishes it at `https://www.cloudflare.com/ips-v4` and
`https://www.cloudflare.com/ips-v6`. Update `CLOUDFLARE_RANGES` and its test when it changes.

## Link email caps

Each address gets at most `KO_SIGNIN_LINKS_PER_ADDRESS_PER_DAY` sign-in emails a day (default 10),
and each client at most `KO_SIGNIN_LINKS_PER_IP_PER_DAY` (default 100). The counts live in Postgres
(`signin_counts`, migration 7), keyed by a hash, so they survive restarts and hold no address. Over
a cap, or if the count cannot be read, the answer is the same as success and no email goes out. The
day is UTC.

## The dev token

- `KO_DEV_TOKEN` still works as a bearer token (for scripts and operators), whatever else is set.
- The "Dev token" box on the sign-in screen shows when `KO_DEV_TOKEN_SIGNIN=on`. When that setting
  is unset, the box shows only if neither `KO_MAIL_PROVIDER` nor `KO_OIDC_ISSUER` is set. So on the
  current Fly deploy (mail on) the box is gone; set `KO_DEV_TOKEN_SIGNIN=on` to bring it back.
- Ten wrong bearer tokens from one client in ten minutes block that client's bearer attempts for the
  rest of the ten minutes (429). Other clients are not affected.
- The server starts when at least one of `KO_MAIL_PROVIDER`, `KO_OIDC_ISSUER` or `KO_DEV_TOKEN` is
  set. Once the owner has signed in by email, `KO_DEV_TOKEN` can be removed
  (`fly secrets unset KO_DEV_TOKEN -a knowledge-ops`) or kept as an operator bearer token. A token
  shorter than 32 characters logs a warning at start.

## Tokens for AI tools

People make their own MCP tokens in Settings, Tokens (or `POST /v1/me/mcp-tokens`). A token starts
with `ko_mcp_`, is shown once, is stored as a SHA-256 hash (`personal_tokens`, migration 7), works
only on `/mcp` and `/v1/entries` (spec 0235), lasts 90 days by default, and stops working when revoked or when the person is
deactivated or erased. At most ten live tokens a person.

## Audit

`/v1/audit` lists `signin` (by link or OpenID Connect), `signin_refused` (at most ten a workspace
every ten minutes, with a count of the rest), `mcp_token_created`, `mcp_token_revoked` and
`member_signin_link`. No entry or log line holds an address or a token. When an admin makes a
sign-in link for someone else and mail is on, that person gets an email saying so (with no link).
