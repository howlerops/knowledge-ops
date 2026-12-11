# 0209 (code): sign-in by link and a Members screen

- **Wave:** 113
- **Crates:** none (`apps/ui`)
- **Depends on:** 0207, 0208

Draft; the lead completes it when 0207 and 0208 have landed. Sign-in screen: email field
and "Email me a link" when `/auth/config` says magic links are on (the same "check your
mail" answer for any email), the `/?magic=…` landing with a "Sign in" button, expired and
used-link states; the token field stays for dev tokens. Settings → Members (admins only):
list with search, invite by email, make or remove admin, deactivate and reactivate, copy
a one-time sign-in link, the last-admin rule shown before the server refuses. Mock API,
tests on phone and desktop, the 0203 overflow check.
