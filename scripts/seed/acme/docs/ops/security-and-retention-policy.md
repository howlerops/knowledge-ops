# Security and data retention policy

Owner: Lucia Ferreira (Head of Security and Compliance). Approved by Ravi Menon on 2026-02-24.
Reviewed annually; next review 2027-02.

## 1. Scope

This policy covers Acme staff, contractors, the Acme Close production environment and the data
that customers put into it. Customer data is anything a customer or a connector sends us: ledger
postings, approvals, comments, attachments and user lists.

## 2. Access

- Production access is by SSO with hardware keys; no shared accounts.
- Engineers get no standing access to customer data. Support and engineering can request
  time-boxed access to a tenant for a ticket (2 hours, logged, reviewed weekly by Nikhil Rao).
- Quarterly access reviews by each manager; leavers lose access on their last day by 17:00.

## 3. Encryption and keys

TLS 1.2 or higher in transit. AES-256 at rest. Per-tenant data keys wrapped by AWS KMS; keys
rotate yearly. Customers on Enterprise can ask for a dedicated KMS key.

## 4. Data retention

| Data | Retention |
|---|---|
| Customer data, active contract | for the term of the contract |
| Customer data after termination | **deleted 60 days after the contract ends**, backups roll off within 35 days after that |
| Audit logs of customer activity | **24 months** |
| Support tickets and attachments | 3 years after the ticket closes |
| Employee records | the legal minimum in each country, then deleted |
| Security logs (our own) | 12 months hot, 7 years archived |

A customer can ask for earlier deletion in writing; we complete it within 10 business days and
send a certificate. Legal holds override all of the above.

## 5. Business continuity

- Recovery point objective: **1 hour**. Recovery time objective: **8 hours**.
- Restore tests twice a year, results reviewed by the CTO.
- The on-call engineer (see the on-call rules) starts the continuity plan if a P1 lasts longer
  than 2 hours.

## 6. Incident handling and breach notification

Security incidents follow the incident process. We notify affected customers without undue delay
and within 72 hours of confirming a personal data breach, as the data processing addendum says.

## 7. Compliance

- SOC 2 Type II, audited by Verity Assurance; the current report covers 2025-07-01 to
  2026-06-30. The next period runs to 2027-06-30.
- ISO 27001 certified on 2026-09-22 (certificate valid 3 years, surveillance audits yearly).
- Penetration test: yearly by an external firm (last one in May 2026, no critical findings, two
  mediums fixed in 4.3).
- We do not process payment card data and are not in scope for PCI DSS.

## 8. Sub-processors

AWS (hosting), Grafana Labs (observability), PagerDuty (alerting), Postmark (transactional
e-mail), and the bank feed aggregator Plaidline. A change is announced to customers 30 days ahead.

## 9. Open items

1. The EU data region needs the same controls evidenced separately; the auditor will test it in
   the 2027 window.
2. A formal vendor risk process is still a spreadsheet.
