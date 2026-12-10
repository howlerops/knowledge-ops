# On-call rota rules

Owner: Arjun Patel. Revised 2026-07-14. Applies to engineers in the primary and secondary rotas
(about 22 people at the moment, 19 on the primary rota).

## The rota

- **One-week shifts**, Monday 10:00 UTC to the next Monday 10:00 UTC. Handover is a 15-minute
  call on Monday morning, with the written summary in `#oncall-handover`.
- A **primary** (answers pages) and a **secondary** (backup; takes over after 10 minutes of no
  acknowledgement). The secondary is the next person in the rota.
- Nobody is primary two weeks in a row. After a primary week you are secondary the week after
  only if the rota has fewer than 12 people (not the case now).
- The Dublin engineers cover the 06:00 to 14:00 UTC window on weekdays as a follow-the-sun
  arrangement, which is why the page rate at night in Austin has dropped by about 60%.

## Expectations

- Respond to a page within 5 minutes during a shift, 10 minutes outside working hours.
- Laptop, charged phone and a connection that can run the VPN.
- No alcohol during your shift and no planned travel without a swap.
- If you are paged for more than 2 hours in a night, you start 4 hours late the next day.

## Pay

On-call stipend: $450 a week for the primary, $200 for the secondary. A page that results in more
than 30 minutes of work after 22:00 local time earns an extra half day off, taken within the
quarter. Stipends go through payroll the month after the shift.

## Swaps and holidays

Swap with a colleague in the rota tool at least 48 hours ahead and tell the SRE lead. Company
holidays: the rota stays, but the stipend doubles.

## Escalation

1. Primary on-call. 2. Secondary. 3. SRE lead (Arjun Patel). 4. VP Engineering (Tomasz Kowalski).
5. CTO (Ravi Menon) for a SEV1 longer than 30 minutes or any suspected security breach.
The security on-call (Nikhil Rao or Lucia Ferreira) is a separate page.

## Training

Everyone shadows two shifts before going primary. The failover drill, held every quarter,
counts as training; every engineer on the rota is expected to attend at least one per year.
