#!/bin/bash
# Spike 0177: put the product files back after the local patch (the one state-changing git command the item allows, for its own edits).
cd /home/user/knowledge-ops || exit 1
git checkout -- crates
rm -f crates/kernel/src/spike_acct.rs
git status --short crates
