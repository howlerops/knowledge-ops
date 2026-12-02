# 0003: Spike: nsh TSX web build

- **Wave:** 0
- **Crate:** none (research)
- **Plan reference:** `docs/PLAN.md` sections 2, 11

## Goal

Find out, with evidence, whether nsh (https://nsh.dev, https://github.com/longbridge/nsh) with
TSX can deliver the web UI this product needs. The owner decides on any fallback; this spike
recommends but does not decide.

## Files you own

- `docs/adr/0004-nsh-web-spike.md` (status: proposed)
- A throwaway experiment directory outside the repository (your scratch space)

## Questions to answer

1. How is a TSX app created, built for the web and served? Size of the web output.
2. Does the web target support what we need: streaming updates from the server (WebSocket or
   SSE, for the acknowledgement and tool-step stream), plain `fetch` to a JSON API, long
   scrolling lists, text input with IME (multilingual), microphone capture (voice
   interviews), OAuth redirect sign-in, routing and deep links?
3. What component set exists (tables, forms, dialogs, markdown rendering, diff views)?
4. How does it handle auth tokens and storage on the web?
5. Maturity signals: release cadence, breaking changes between recent versions, open issues
   on the web target, documentation coverage.
6. Actually install the toolchain and build a hello-world TSX app for web if the environment
   allows; record exactly what happened, including failures.

## Deliverable

The ADR, with findings per question (each marked verified-by-running, read-in-source, or
read-in-docs), a list of gaps with severity, and a recommendation among (a) nsh TSX for all
targets, (b) nsh for desktop/mobile with a conventional web UI, (c) conventional web UI only.

## Out of scope

Building product UI. Changing any crate in this repository.
