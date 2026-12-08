#!/usr/bin/env python3
"""Spike 0163: a diagnostic on top of port.py (run port.py apply first): log lines (target spike_carry, level warn) for conflict detection's kept set:
at attach whether the engine had one, whether it was at the run's head, whether advancing it worked and how big it is; at the end of a detect run how many
subjects the run read itself. Used for one short row to see why the by-subject reads did not fall (section 5 of the report). Restore with restore.sh."""
import os
import sys

ROOT = os.getcwd()


def edit(path, old, new):
    p = os.path.join(ROOT, path)
    s = open(p).read()
    if s.count(old) != 1:
        sys.exit(f"{path}: expected 1 of {old!r}, found {s.count(old)}")
    open(p, "w").write(s.replace(old, new))


edit("crates/conflict/src/carry.rs", """    pub(crate) fn head_is(&self, head: &CommitId) -> bool {""", """    pub(crate) fn sizes(&self) -> (usize, usize) {
        (self.subjects.len(), self.empty.len())
    }

    pub(crate) fn head_is(&self, head: &CommitId) -> bool {""")
edit("crates/conflict/src/detect.rs", """        let mut kept = carry
            .take(self.ctx.tenant())
            .unwrap_or_else(|| Kept::new(head.clone()));
        if !kept.head_is(&head) && !kept.advance(self.store, self.ctx, &head).await? {
            kept = Kept::new(head);
        }
""", """        let taken = carry.take(self.ctx.tenant());
        let had = taken.is_some();
        let mut kept = taken.unwrap_or_else(|| Kept::new(head.clone()));
        let at_head = kept.head_is(&head);
        let mut advanced = true;
        if !at_head {
            advanced = kept.advance(self.store, self.ctx, &head).await?;
        }
        if !advanced {
            kept = Kept::new(head);
        }
        let (s, e) = kept.sizes();
        tracing::warn!(target: "spike_carry", had, at_head, advanced, subjects = s, empty = e, "attach");
""")
edit("crates/conflict/src/detect.rs", """    run.release(carry);
    run.finish(
        branch,
        &head,""", """    tracing::warn!(target: "spike_carry", reads = run.by_subject.len(), carried = run.carried.is_some(), "detect end");
    run.release(carry);
    run.finish(
        branch,
        &head,""")
print("diag applied")
