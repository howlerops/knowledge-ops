# ADR 0005: Where coding agents run

- **Status:** accepted 2026-12-02 by the owner
- **Date:** 2026-12-02

## Context

The owner wants agents to run distributed, on remote machines, against a shared set of work,
supervised with Herdr; wants the admin to set up agents and their subscriptions once with
any harness; and wants each employee to reach their agents' work over Tailscale with the
Herdr app. Cloudflare was the first idea for hosting, but it does not have to be Cloudflare.

Facts established by research on 2026-12-02 (vendor documentation; not hands-on testing):

- **Herdr** (herdr.dev, Apache-2.0) is a terminal runtime: one server per machine owns panes
  that agent CLIs run in, reports each pane as working, blocked or idle, and has a CLI and
  socket API to start, prompt, wait on and read agents. It reaches machines over plain SSH
  (`herdr machine add <host>`), does not copy secrets to the remote host, and has no task
  queue, no hosting, and no documented multi-user or Tailscale features. Agent logins
  therefore live on the remote host's own disk.
- **This workspace needs a large machine.** One optional dependency (the Omnigraph engine)
  took 44 minutes and a 3.8 GB build directory to compile on 4 cores.
- **Small sandbox platforms do not fit**: Cloudflare Containers cap at 4 vCPU / 12 GiB /
  20 GB with ephemeral disk; Daytona documents 4 vCPU / 8 GB / 10 GB; E2B 8 vCPU / 8 GiB.
- **Options that fit the size:**

| Option | Size confirmed | Persistent disk | Tailscale | Cost when idle | Notes |
|---|---|---|---|---|---|
| Hetzner Cloud VM (CCX33) | 8 dedicated vCPU / 32 GB / 240 GB NVMe | yes | ordinary VM, kernel Tailscale | billed while powered off; snapshot and delete to stop | about EUR 0.19/h; stock showed unavailable on the day |
| Fly Machines + volumes | 8 vCPU, 16 to 64 GB; volumes to 500 GB | yes | official Tailscale guide | stopped machines bill storage only | 8x price not determined |
| Fly Sprites | 8 vCPU, 100 GB; RAM not determined | yes, with checkpoints | no Tailscale doc; own proxy | no compute billed when idle | idles after about 30 s |
| Coder (self-hosted) on any cloud | your infrastructure | yes, by template | built on Tailscale's open-source stack; joining your own tailnet not determined | your infrastructure | adds per-user workspaces and a control plane |
| Kubernetes StatefulSet per host | your cluster | PVC | Tailscale operator | scale to zero | same platform the product will run on |
| Vercel Sandbox | 8 vCPU / 16 GB (Pro); 32 / 64 (Enterprise) | yes | not determined | snapshot storage only | the only documented Herdr integration (a sandbox per pane, login inside the sandbox) |
| GitHub Codespaces | up to 32 cores / 128 GB | yes | not determined | storage only | 8-core about USD 0.72/h |

**Correction (2026-12-02):** the description of Herdr's status detection below (and any
mention of an "OSC 7501" protocol) came from documentation summaries. What a real Herdr
0.9.5 does is recorded in `docs/adr/0007-herdr-adapter-findings.md`, which supersedes it.

## Decision

1. **Agent hosts are persistent Linux VMs behind a provider-agnostic contract**: "a machine
   reachable by SSH over the tailnet, with Herdr, the harness CLIs, the toolchain and a
   build cache". The provisioning script and runner are written against that contract, so
   the provider can change without touching the lifecycle.
2. **Start on plain VMs** (Hetzner CCX33 or an equivalent 8 vCPU / 32 GB / 200 GB machine
   from whichever cloud the owner already uses). It is the only option confirmed at the
   needed size with no runtime cap, and it matches Herdr's plain-SSH model exactly.
3. **One host per employee**, tagged in Tailscale so the ACL gives each person their own
   host and the admin all of them.
4. **The work queue stays in the repo** (ADLC sections 2 to 4, spec 0024). Hosts need only
   git access; there is no dispatcher service.
5. **Revisit Kubernetes when the product's cluster exists**, so agent hosts and the product
   share one platform, and **Vercel Sandbox** if its Herdr plugin proves better than a
   server per host.

## Consequences

- Idle cost is real on plain VMs (billed while powered off). Mitigation: snapshot and
  delete hosts that are idle for days; or choose Fly Machines if idle cost matters more than
  simplicity.
- Subscription logins are per host and done by hand. They must not be baked into an image
  shared between hosts: that would copy one person's session to many machines, and may
  breach the harness vendor's terms. Each host is logged in individually.
- A compromised host holds live harness sessions and a git credential. Hosts get a
  deploy credential scoped to this repository and to pushing `work/*` branches and the
  claims ref only; they cannot push to the default branch.
- Nothing here has been run. The first step after approval is a one-host proof: provision,
  log in, run the runner on one work item, attach from the Herdr app.

## Not determined

Herdr's behaviour with several operating-system users on one host; whether the Herdr app
works over Tailscale SSH (as opposed to OpenSSH on a tailnet address); Fly 8x pricing;
Hetzner stock; harness vendors' terms for unattended use of subscription logins on servers.

## Alternatives considered

Cloudflare Containers with snapshots (too small, ephemeral, no interactive login story);
a dispatcher service owning the queue (rejected by the owner in favour of git as the lock);
per-task ephemeral sandboxes (cannot hold subscription logins or a warm build cache).
