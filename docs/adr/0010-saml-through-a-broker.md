# ADR 0010: SAML through a broker; the product speaks OIDC only

- **Status:** accepted
- **Date:** 2026-12-03
- **Spec:** 0040

## Context

Customers sign in with Google, Microsoft or an enterprise identity provider; some of those
only offer SAML. SAML means validating XML signatures, which has a long history of
canonicalisation and signature-wrapping vulnerabilities.

## Decision

The product implements OpenID Connect only (authorization code with PKCE, full ID-token
validation, RS256 and ES256). SAML customers are served by the identity component the plan
already calls for: an open-source broker we host (Dex or Keycloak) that speaks SAML to the
customer's provider and presents itself to us as an OIDC provider. We do not implement XML
signature validation ourselves.

## Consequences

- One sign-in code path to audit. `ko-auth` has no XML dependency.
- A SAML customer needs the broker deployed and configured (an operator task); the product
  is configured with the broker's issuer exactly as with Google (`KO_OIDC_ISSUER`).
- Group and user provisioning stays SCIM 2.0, independent of how sign-in is done.
- Per-tenant OIDC configuration (a different provider per tenant) is out of scope for now.
