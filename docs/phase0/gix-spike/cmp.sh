#!/bin/sh
# usage: cmp.sh <repo>  (git env must be set by caller)
B=/private/tmp/claude-501/s/282668278041/scratchpad/gix-spike/target/release/gixspike
git -C "$1" status --porcelain=v1 -uall | python3 -c '
import sys
for l in sys.stdin:
    l=l.rstrip("\n"); x,y,path=l[0],l[1],l[3:]
    if x=="?" : print("?? "+path); continue
    if x!=" ": print(x+"  "+path)
    if y!=" ": print(" "+y+" "+path)
' | sort > /tmp/claude-501/s/282668278041/scratchpad/gix-spike/git.out
$B status "$1" 2>/tmp/claude-501/s/282668278041/scratchpad/gix-spike/gix.err | sort > /tmp/claude-501/s/282668278041/scratchpad/gix-spike/gix.out
cat /tmp/claude-501/s/282668278041/scratchpad/gix-spike/gix.err
wc -l /tmp/claude-501/s/282668278041/scratchpad/gix-spike/git.out /tmp/claude-501/s/282668278041/scratchpad/gix-spike/gix.out | head -2
diff /tmp/claude-501/s/282668278041/scratchpad/gix-spike/git.out /tmp/claude-501/s/282668278041/scratchpad/gix-spike/gix.out && echo IDENTICAL
