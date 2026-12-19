#!/bin/sh
# Probe 2a: one line a second, forever, until the reader goes away.
i=0
while :; do
  i=$((i + 1))
  echo "tick $i"
  sleep 1
done
