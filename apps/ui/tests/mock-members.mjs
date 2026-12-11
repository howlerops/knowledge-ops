// The sign-in-by-link and members routes of the mock API (spec 0208, ADR 0022), kept to the shapes and refusals of
// crates/api (magic.rs, members.rs). Change both together. Addresses are @example.com only.
import crypto from "node:crypto";

const HOUR = 3600 * 1000;
const iso = (msAgo) => new Date(Date.now() - msAgo).toISOString();

/** The members of the mock workspace. `lea` and `ann` are the people the tokens sign in as. */
export function memberState() {
  return {
    scim: false,
    seq: 1,
    list: [
      { id: "person-lea", name: "Lea Hartmann", email: "lea@example.com", admin: true, active: true, last_sign_in: iso(3 * HOUR), invited_by: null, pending: false },
      { id: "person-sam", name: "Sam Ortega", email: "sam@example.com", admin: true, active: true, last_sign_in: iso(26 * HOUR), invited_by: "person-lea", pending: false },
      { id: "person-ann", name: "Ann Beaumont", email: "ann@example.com", admin: false, active: true, last_sign_in: iso(2 * 24 * HOUR), invited_by: "person-lea", pending: false },
      { id: "person-ben", name: "Ben Okafor", email: "ben@example.com", admin: false, active: true, last_sign_in: null, invited_by: "person-lea", pending: true },
      { id: "person-mara", name: "Mara Lindqvist-Featherstonehaugh", email: "mara.lindqvist-featherstonehaugh@subdomain.example.com", admin: false, active: false, last_sign_in: iso(45 * 24 * HOUR), invited_by: "person-lea", pending: false },
    ],
    // People the mock refuses to change, as the server does for the operator's own identity.
    breakGlass: new Set(),
    // Sign-in links by person (the server keeps five at most).
    liveLinks: {},
    bodies: [],
  };
}

/** A link token with the server's shape: 43 characters of base64url. */
export const newToken = () => crypto.randomBytes(32).toString("base64url");

const plausible = (email) => {
  const e = String(email).trim().toLowerCase();
  const at = e.indexOf("@");
  return at > 0 && e.length <= 254 && !/\s/.test(e) && e.slice(at + 1).includes(".") && !e.slice(at + 1).includes("@");
};

/** The person a dev token or a cookie stands for, made on first use for people who have no token. */
export function personFor(state, memberId, tokens) {
  const key = Object.keys(tokens).find((k) => tokens[k].person === memberId);
  if (key) return key;
  const m = state.members.list.find((x) => x.id === memberId);
  const k = `member:${memberId}`;
  state.auth.people[k] = {
    person: memberId, display_name: m.name.split(" ")[0], roles: m.admin ? ["admin"] : ["member"],
    can: m.admin ? ["merge", "resolve_conflict", "manage_skill", "admin"] : [], teams: [],
  };
  return k;
}

/** `/auth/magic/*`: start, verify, finish. Returns true when it answered. */
export function handleMagic({ req, url, body, state, res, json, err, setCookie, tokens }) {
  const a = state.auth;
  if (url.pathname === "/auth/magic/start" && req.method === "POST") {
    a.starts.push(body.email);
    if (a.startLimit !== null) return err(res, 429, "rate_limited", "too many sign-in requests; try again shortly", { retry_after_seconds: a.startLimit });
    if (!plausible(body.email)) return err(res, 400, "bad_request", "that is not an email address");
    // The same answer for every well-formed address, known or not.
    return json(res, 202, { status: "check_your_email" });
  }
  if (url.pathname === "/auth/magic/verify" && req.method === "GET") {
    const t = url.searchParams.get("token");
    res.writeHead(302, { location: t && /^[A-Za-z0-9_-]{43}$/.test(t) ? `/?magic=${t}` : "/?signin_error=link_invalid", "referrer-policy": "no-referrer" });
    return res.end();
  }
  if (url.pathname === "/auth/magic/finish" && req.method === "POST") {
    if (req.headers["x-requested-with"] !== "ko") return err(res, 403, "csrf", "cross-site request refused");
    if (a.finishLimit !== null) return err(res, 429, "rate_limited", "too many sign-in requests; try again shortly", { retry_after_seconds: a.finishLimit });
    const link = a.links.get(body.token);
    a.finishes += 1;
    if (!link || link.used || link.expired) return err(res, 410, "link_invalid", "this sign-in link has expired or was already used; ask for a new one");
    link.used = true; // spent, whatever comes next
    const m = state.members.list.find((x) => x.id === link.person);
    if (!m || link.erased) return err(res, 403, "person_erased", "this account was erased");
    if (!m.active) return err(res, 403, "deactivated", "your account in this workspace has been deactivated");
    a.session = true;
    a.person = personFor(state, m.id, tokens);
    m.last_sign_in = new Date().toISOString();
    m.pending = false;
    setCookie("ko_session=mock-session; Path=/; HttpOnly; SameSite=Lax");
    return json(res, 200, { redirect: "/" });
  }
  return false;
}

/** `/v1/members*`. Returns true when it answered. */
export function handleMembers({ p, m, body, who, state, res, json, err }) {
  if (p !== "/v1/members" && !p.startsWith("/v1/members/")) return false;
  const ms = state.members;
  if (!who.can.includes("admin") || ms.forbid) return err(res, 403, "forbidden", "not permitted");
  ms.bodies.push({ method: m, path: p, body });
  const scimRefuse = () => err(res, 409, "scim_managed", "your identity provider manages this; change it there");
  const counted = () => ms.list.filter((x) => x.admin && x.active && !ms.breakGlass.has(x.id));
  if (p === "/v1/members" && m === "GET") {
    return json(res, 200, { members: ms.list, scim_managed: ms.scim, magic_link: state.auth.magic });
  }
  if (p === "/v1/members" && m === "POST") {
    const email = String(body.email ?? "").trim().toLowerCase();
    if (!plausible(email)) return err(res, 400, "bad_request", "that is not an email address");
    const name = body.name === undefined ? email.split("@")[0] : String(body.name).trim();
    if (name === "" || [...name].length > 200) return err(res, 400, "bad_request", "name must be 1 to 200 characters without control characters");
    if (ms.scim) return scimRefuse();
    if (ms.list.some((x) => x.email === email)) return err(res, 409, "already_member", "this person is already a member");
    if (email.endsWith("@elsewhere.example")) return err(res, 409, "email_in_use", "this email address belongs to another workspace");
    const member = { id: `person-new-${ms.seq++}`, name, email, admin: body.admin === true, active: true, last_sign_in: null, invited_by: who.person, pending: true };
    ms.list.push(member);
    const link_sent = body.send_link === true && state.auth.magic;
    return json(res, 201, { member, link_sent });
  }
  const link = /^\/v1\/members\/([^/]+)\/signin-link$/.exec(p);
  const one = /^\/v1\/members\/([^/]+)$/.exec(p);
  const target = ms.list.find((x) => x.id === decodeURIComponent((link ?? one)?.[1] ?? ""));
  if (link && m === "POST") {
    if (!target) return err(res, 404, "not_found", "not found");
    if (!target.active) return err(res, 409, "member_inactive", "this person is deactivated; reactivate them first");
    if ((ms.liveLinks[target.id] ?? 0) >= 5) return err(res, 429, "too_many_links", "this person already has five unused sign-in links");
    ms.liveLinks[target.id] = (ms.liveLinks[target.id] ?? 0) + 1;
    const token = newToken();
    state.auth.links.set(token, { person: target.id, used: false, expired: false });
    state.auth.lastLink = token;
    const prefix = state.auth.publicUrl ?? "";
    return json(res, 201, { url: `${prefix}/auth/magic/verify?token=${token}`, expires_at: new Date(Date.now() + 1800 * 1000).toISOString(), expires_in_seconds: 1800 });
  }
  if (one && m === "PATCH") {
    if (!target) return err(res, 404, "not_found", "not found");
    if (body.admin === undefined && body.active === undefined && body.name === undefined) return err(res, 400, "bad_request", "give at least one of admin, active, name");
    if (body.name !== undefined && (String(body.name).trim() === "" || [...String(body.name).trim()].length > 200)) return err(res, 400, "bad_request", "name must be 1 to 200 characters without control characters");
    if (ms.scim && (body.active !== undefined || body.name !== undefined)) return scimRefuse();
    if (ms.scim && body.admin === false && target.scimAdmin) return scimRefuse();
    const removes = body.admin === false && target.admin;
    const deactivates = body.active === false && target.active;
    if (removes || deactivates) {
      if (ms.breakGlass.has(target.id)) return err(res, 409, "break_glass_identity", "this person holds the operator's dev token and cannot be changed here");
      const c = counted();
      if (c.some((x) => x.id === target.id) && c.every((x) => x.id === target.id)) return err(res, 409, "last_admin", "this is the last active admin; make someone else an admin first");
    }
    if (body.name !== undefined) target.name = String(body.name).trim();
    if (body.admin !== undefined) target.admin = body.admin;
    if (body.active !== undefined) {
      target.active = body.active;
      if (!body.active) for (const l of state.auth.links.values()) if (l.person === target.id) l.expired = true;
    }
    return json(res, 200, target);
  }
  return err(res, 404, "not_found", "not found");
}
