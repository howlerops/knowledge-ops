#!/bin/bash
# Spike 0177: after chain.sh: the control row (mixed 7.5 a second at latency 0 for 60 s, the length of 0174's mixed rows).
HERE=$(dirname "$0")
while pgrep -f "chain.sh" > /dev/null; do sleep 5; done
MIXSECS=60 $HERE/run_study.sh "mx75c:mixed:7.5:0"
echo "chain2 finished $(date +%T)"
