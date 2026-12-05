"""Signing in people without an identity provider of our own making a bypass.

The only credential that authenticates without OIDC is the dev admin's `KO_DEV_TOKEN`.
Everyone else signs in through OpenID Connect (`/auth/login` -> provider -> `/auth/callback`),
which creates the person on first sign-in while the tenant has no SCIM token, and gives a
`ko_session` cookie. `stub.py` is the provider; this module plays the browser.
"""

from __future__ import annotations

import urllib.parse

import aio


class Person:
    def __init__(self, email: str, client: aio.Client, bearer: str | None = None):
        self.email = email
        self.client = client
        self.bearer = bearer
        self.cookie: str | None = None
        self.id: str | None = None

    def headers(self, write: bool = False) -> dict:
        if self.bearer:
            return {"authorization": "Bearer " + self.bearer}
        h = {"cookie": self.cookie or ""}
        if write:  # cookie requests other than GET need the CSRF header and an Origin
            h["x-requested-with"] = "ko"
            h["origin"] = f"http://{self.client.host}:{self.client.port}"
        return h

    async def req(self, method: str, path: str, body=None, timeout: float = 120.0, extra=None):
        h = self.headers(write=method not in ("GET", "HEAD"))
        if extra:
            h.update(extra)
        return await self.client.request(method, path, body, h, timeout)

    async def sign_in(self, idp: aio.Client, source: str | None = None) -> None:
        """`/auth/*` is rate limited to 60 requests a minute per peer address (signin.rs
        RATE_LIMIT), so a harness signing in many people uses one loopback source address
        (127.x.y.z) per person, as many offices behind many gateways would. The limit itself is
        a finding for a single ingress address; see the report."""
        auth = aio.Client(self.client.host, self.client.port, limit=4, source=source) if source else self.client
        r = await auth.request("GET", "/auth/login?return_to=/", timeout=30)
        if r.status not in (302, 303, 307) or "location" not in r.headers:
            raise RuntimeError(f"login did not redirect: {r.status} {r.text()[:120]}")
        login_cookie = "; ".join(c.split(";")[0] for c in r.cookies)
        loc = urllib.parse.urlsplit(r.headers["location"])
        path = loc.path + "?" + loc.query + "&" + urllib.parse.urlencode({"x_email": self.email})
        a = await idp.request("GET", path, timeout=30)
        if a.status not in (302, 303) or "location" not in a.headers:
            raise RuntimeError(f"authorize failed: {a.status} {a.text()[:120]}")
        cb = urllib.parse.urlsplit(a.headers["location"])
        c = await auth.request("GET", cb.path + "?" + cb.query, headers={"cookie": login_cookie}, timeout=30)
        sess = [x.split(";")[0] for x in c.cookies if x.startswith("ko_session")]
        if not sess:
            raise RuntimeError(f"callback gave no session: {c.status} {c.headers.get('location')}")
        if source:
            await auth.close()
        self.cookie = sess[0]
        me = await self.req("GET", "/v1/me")
        if me.status != 200:
            raise RuntimeError(f"/v1/me after sign-in: {me.status}")
        self.id = me.json()["person"]
