# ADR 0002: Build against a Store trait with an in-memory backend first

- **Status:** accepted
- **Date:** 2026-12-02

## Context
The plan embeds Omnigraph, but whether its engine can be used as a library with one graph per
tenant is unverified (plan section 11), and the owner wants to decide on any fallback. Every
other crate needs storage to be testable now.

## Decision
`ko-store` defines a `Store` trait (commits, branches, three-way merge, time travel) and ships
a deterministic in-memory backend used by all tests. The Omnigraph backend is a second
implementation of the same trait, added after the spike in spec 0006 is reviewed by the owner.

## Consequences
All crates are testable offline. The Omnigraph choice stays contained in one crate. The
in-memory backend is not a production store.

## Alternatives considered
Blocking all work on the spike; coding directly against Omnigraph's API.
