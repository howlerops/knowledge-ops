# Acme Close architecture

Owner: Ravi Menon (CTO). Last revised 2026-07-21 by Ingrid Solheim and Arjun Patel.

## One page overview

Acme Close is a multi-tenant web application. A customer's data lives in one Postgres schema per
tenant; services are shared. The system has five parts.

1. **Web application and API gateway.** A TypeScript single-page app served from a CDN, talking
   to a gateway (Go) that authenticates requests (SAML or password plus TOTP), enforces plan
   limits and routes to services. Public API: REST with idempotency keys, rate limit 50
   requests per second per tenant on Growth, 200 on Scale and Enterprise.
2. **Workflow engine ("Conductor").** Go service. A workflow is a state machine; every state
   change is appended to an event log (Kafka, then Postgres) and the current state is a
   projection of that log. This is what makes runs replayable and the audit trail complete.
   The engine runs about 1.9 million workflow steps a day.
3. **Connectors.** Stateless workers, one per ledger or bank feed: NetSuite, QuickBooks Online,
   SAP Business One, Sage Intacct (beta) and the bank feed aggregator. Each connector has its own
   queue and its own back-off, so a slow ledger cannot stall the engine.
4. **Data stores.** Postgres 16 on AWS RDS (multi-AZ) for tenant data and the event projection;
   Redis for sessions and short-lived caches; S3 for attachments and exports, encrypted with a
   per-tenant key held in AWS KMS.
5. **Platform.** AWS us-east-2 is the primary region, us-west-2 holds the disaster recovery
   replica. Kubernetes (EKS), Terraform, GitHub Actions. Observability: OpenTelemetry into
   Grafana Cloud; paging through PagerDuty.

## Availability and recovery

- **Availability target.** We commit to **99.95% monthly availability for all paid plans**; the
  measured figure for the last twelve months is 99.96%.
- **Recovery.** Recovery point objective (RPO) 15 minutes, recovery time objective (RTO) 4 hours,
  tested twice a year. The last full restore test was 2026-09-17 and took 3 hours 22 minutes.
- **Deploys.** About 30 production deploys a week, rolling, with automatic rollback if the
  error budget burn rate exceeds 6x over 10 minutes.
- **Backups.** Continuous WAL archiving plus a nightly snapshot, kept 35 days.

## Data handling

- Encryption in transit (TLS 1.2 or higher) and at rest (AES-256).
- Tenant isolation: a schema per tenant, row-level security as a second line, and a
  tenant-scoped database role per request.
- **Audit logs** (who approved, edited or exported what) are kept for **13 months** in the
  product and can be exported on Scale and Enterprise.
- Data location: United States today. The EU region (Frankfurt, eu-central-1) is in private
  beta; see the roadmap.

## Known weak spots (as of July 2026)

1. The close dashboard totals are served from a cache that is invalidated by a timer, not by
   events. A stale cache is possible (it happened on 2026-08-27).
2. The NetSuite v1 connector polls saved searches and can hit NetSuite concurrency limits for
   customers with more than 100,000 transactions a month.
3. Postgres failover is automatic but needs a manual step if a replication slot is stuck
   (the cause of the 2026-05-14 outage).
4. Per-tenant schemas make schema migrations slow: 212 tenants today, a migration takes about
   40 minutes. Above roughly 400 tenants we need a different approach.

## Decisions we took and why

- *One schema per tenant, not a database per tenant.* Cheaper, and good enough isolation for the
  size of customers we have; revisit for customers who require physical isolation.
- *Go for the engine and connectors.* The team can hire for it and the concurrency model fits.
- *Event log as the source of truth for runs.* Audit and replay come for free; the price is
  storage (about 1.4 TB of events a month).
