---
id: bwrap-merged-usr-loader-missing
type: gotcha
title: bwrap /usr-only bind cannot exec on merged-usr hosts
summary: bwrap --ro-bind /usr /usr alone fails on Arch (merged-usr): the /lib64 loader is a symlink outside /usr. Bind /lib64, /lib and /bin too, as the T-0047 probe does.
tags: [gotcha, sandbox, bwrap, linux, security]
related: [aos-sandbox, adr-0014-irreversible-tool-approval-and-sandbox-policy]
sources: [crates/aos-sandbox/src/bwrap.rs::probe, crates/aos-sandbox/src/bwrap.rs::bwrap_argv, crates/aos-sandbox/tests/bwrap.rs, tasks/T-0047.json, tasks/reports/T-0047.md]
status: active
confidence: verified
last_verified: 2026-11-30@7dbc936
---
**Symptom:** `bwrap --unshare-all --ro-bind /usr /usr true` prints `execvp true: No such file or directory` and exits 1, although `/usr/bin/true` exists. Every bwrap test would skip or fail.

**Cause:** on merged-usr hosts (Arch) `/lib64`, `/lib` and `/bin` are symlinks into `/usr` that sit outside the bind. `true` is dynamically linked with interpreter `/lib64/ld-linux-x86-64.so.2`, which is absent in the sandbox, so execve returns ENOENT. Observed on Arch with bubblewrap 0.13.1 (T-0047 report).

**Fix:** also bind the system dirs: `--ro-bind-try /lib64 /lib64 --ro-bind-try /lib /lib --ro-bind-try /bin /bin`. `bwrap::probe` and `bwrap_argv` bind `/etc /bin /sbin /lib /lib64` this way (`SYSTEM_RO_TRY`). The 4-bind command exits 0 on this host.

**Detect earlier:** run the literal probe command on the dev host before a card is written; the T-0047 card shipped with the `/usr`-only form and was corrected by the planner during review.
