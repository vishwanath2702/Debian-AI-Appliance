# Pragna — Engineering Census

This document preserves dated engineering measurements for Pragna
and Loom. It includes the November 18, November 23, November 24,
December 22, December 23 and December 24, 2026 checkpoints.

See the [Pragna software stack](pragna/software-stack.md) for
component descriptions and installation behaviour.

## November 18, 2026 — Engineering census

The following Step 0707 measurements were recorded on November 18.
The original report labelled them November 17 measurements;
that historical label is retained in the table for accuracy.

**Measurement recorded at:** `2026-11-18T02:55:01+05:30`

**Measured Git HEAD:** `4586d9a73ad39794294f69e9fea9ebd25f4e482c`

| Metric | November 17 measurement |
| --- | ---: |
| Git commits (locally available `--all` history) | 835 |
| Cumulative lines added | 179,468 |
| Cumulative lines deleted | 32,856 |
| Cumulative line changes | 212,324 |
| Source/configuration files | 384 |
| Total lines | 143,023 |
| Nonblank lines | 115,944 |
| Approximate Python functions | 1,736 |
| Approximate Rust functions | 3,394 |
| Approximate Shell functions | 235 |
| Python `test_*` definitions | 1,170 |
| Rust test attributes | 1,674 |
| Test-related files | 144 |

**Language breakdown:**

| Language/configuration | Files | Lines |
| --- | ---: | ---: |
| Rust | 102 | 73,744 |
| Python | 168 | 29,735 |
| Markdown | 39 | 26,604 |
| Shell | 40 | 12,112 |
| Systemd | 8 | 179 |
| TOML | 14 | 264 |
| YAML | 10 | 157 |
| JSON | 2 | 56 |
| JavaScript | 1 | 172 |

**Methodology:** Read-only Step 0707. Counts include Git-tracked
and nonignored untracked files with selected source/configuration
extensions, excluding symlinks. Physical line counts include blank
lines and comments. Function and test counts use regular-expression
approximations. Historical changes cover locally available Git
`--all` history. No tests were executed during measurement.

**Timestamp interpretation:** The timestamp above records when
these Step 0707 results were entered into the Engineering Census.
It is not the original execution timestamp of Step 0707.

**Comparability:** Direct equivalence with the November 16 Step 0580
measurement has not been established. Differences between dated
measurements must not be interpreted as exact development deltas.

## Update policy

Publish new dated censuses at major milestones. Preserve the
measurement timestamp, Git revision, scope and methodology.
Older snapshots remain accessible through Git history.

## November 23, 2026 — Pragna documentation checkpoint


This checkpoint records the SearXNG integration and the
subsequent read-only repository inventory.

- Git commit: `cb27b8df`, verified on `origin/master`.
- SearXNG commit: 83 files changed.
- Selected verification: 599 tests passed across 51 suites.
- Documentation inventory: 39 files in the inspection scope.
- Five declared offline artifacts were present locally.
- Six unrelated untracked development files were preserved.

### Offline artifact inventory

| Artifact | Observed size (bytes) |
| --- | ---: |
| `open-webui-v0.13.0-slim.tar` | 624,397,824 |
| `pgvector-pg17.tar` | 450,816,000 |
| `tika-3.3.3.0.tar` | 401,518,080 |
| `searxng-amd64.tar` | 284,349,440 |
| `nomic-embed-text-ollama.tar` | 274,309,120 |

The archive manifests declare checksums. The inventory recorded
presence and size but did not independently recompute every hash.

These are repository and build-workspace observations, not an
installed-laptop software census. The November 18 quantitative
measurement remains a separate historical snapshot.

## November 18–23, 2026 — Quantitative engineering comparison

This comparison was measured on November 24, 2026, using
Step 1419. It compares the Git-tracked source/configuration
files at two historical revisions.

- November 18 baseline: `4586d9a73ad39794294f69e9fea9ebd25f4e482c`
- November 23 SearXNG checkpoint: `cb27b8df92f2b6404719926f64db34e7643eab00`
- Commits between revisions: **16**

| Metric | Nov 18 | Nov 23 | Change |
| --- | ---: | ---: | ---: |
| Tracked source/config files | 378 | 475 | +97 |
| Total lines | 142,036 | 166,211 | +24,175 |
| Nonblank lines | 115,027 | 135,447 | +20,420 |
| Approximate Python functions | 1,708 | 2,758 | +1,050 |
| Approximate Rust functions | 3,299 | 3,300 | +1 |
| Approximate Shell functions | 235 | 254 | +19 |
| Python test definitions | 1,164 | 1,874 | +710 |
| Rust test attributes | 1,674 | 1,674 | 0 |
| Test-related files | 144 | 207 | +63 |

### Language breakdown

| Language | Nov 18 files | Nov 23 files | Nov 18 lines | Nov 23 lines | Line change |
| --- | ---: | ---: | ---: | ---: | ---: |
| Rust | 102 | 102 | 73,744 | 73,768 | +24 |
| Python | 163 | 251 | 28,861 | 51,369 | +22,508 |
| Markdown | 39 | 39 | 26,539 | 26,697 | +158 |
| Shell | 40 | 43 | 12,112 | 13,464 | +1,352 |
| Systemd | 8 | 8 | 179 | 179 | 0 |
| TOML | 14 | 14 | 264 | 264 | 0 |
| YAML | 10 | 12 | 157 | 171 | +14 |
| JSON | 1 | 5 | 8 | 127 | +119 |
| JavaScript | 1 | 1 | 172 | 172 | 0 |

### Measurement notes

- Both revisions were measured with the same Git-tracked-file
  methodology, using selected file extensions.
- The historical November 18 census included nonignored untracked
  files. Its original figures are preserved above and must not
  be directly subtracted from these tracked-file figures.
- Function and test counts are regular-expression approximations,
  not semantic code analysis.
- File and line changes are net differences between snapshots,
  not necessarily newly authored code.
- `git diff --shortstat` reported 133 files changed,
  25,451 insertions and 115 deletions.
- These measurements do not establish installed-laptop behavior
  or ISO validation status.

## November 24, 2026 — Timestamped engineering census

**Measurement timestamp:** `2026-11-24T03:00:46.172332+05:30` (IST)

**Git revision:** `6bbebd965d5927ce11c29c43c63373695ac307e7` (`master`)

**Method:** Read-only scan of tracked, existing, nonsymlink source/config files
using selected filename extensions. Counts are approximate where based on
regular-expression matching. Untracked files and generated build outputs
are excluded. Tracked working tree was clean; no files were skipped.

| Metric | November 24 measurement |
|---|---:|
| Tracked source/config files | 474 |
| Total lines | 165,987 |
| Nonblank lines | 135,276 |
| Python functions (approx.) | 2,758 |
| Rust functions (approx.) | 3,261 |
| Shell functions (approx.) | 254 |
| Python test definitions | 1,874 |
| Rust test attributes | 1,674 |
| Test-related files | 207 |

### File-type breakdown

| Type | Files | Lines |
|---|---:|---:|
| JSON | 5 | 127 |
| JavaScript | 1 | 172 |
| Markdown | 39 | 26,486 |
| Python | 251 | 51,369 |
| Rust | 102 | 73,768 |
| Shell | 43 | 13,464 |
| Systemd | 7 | 166 |
| TOML | 14 | 264 |
| YAML | 12 | 171 |

**Comparability note:** This snapshot uses the Step 1423 scanner.
Its extension selection and Rust-function matching are not identical
to the November 18–23 comparison scanner. Differences in totals,
including the 474-versus-475 file count, must not be interpreted as
code changes without a like-for-like recount.

**Verification:** Step 1423 PASS; skipped files: 0.
No ISO build, source edit, commit, or push was performed by the census scan.

## December 22, 2026 — Pragna engineering census

**Measurement timestamp (IST)** `2026-12-22T21:49:52+05:30`

**Measured Git revision** [`2ea29142`](https://github.com/vishwanath2702/Debian-AI-Appliance/commit/2ea291421c36253153636f2fc92048634608eae4)

**Branch** `master`

**Measurement step** `0177-A`

This census measures the published source revision before the
documentation update and the next ISO build.

### Repository measurements

| Metric | Measurement |
|---|---:|
| Tracked Git files | 602 |
| Selected source/configuration files | 550 |
| Total physical lines | 200,672 |
| Nonblank lines | 163,992 |
| Blank lines | 36,680 |
| Python functions | 3,774 |
| Rust functions | 3,562 |
| Shell functions | 262 |
| Python test definitions | 2,385 |
| Rust test attributes | 1,784 |
| Test-related files | 248 |
| Commits reachable from measured revision | 872 |
| Direct desktop package entries | 76 |

### Language and configuration breakdown

| Type | Files | Physical lines | Nonblank lines |
|---|---:|---:|---:|
| Python | 316 | 79,363 | 65,922 |
| Rust | 103 | 78,183 | 65,655 |
| Markdown | 39 | 26,688 | 18,312 |
| Shell | 45 | 13,974 | 11,745 |
| JSON | 9 | 1,598 | 1,598 |
| TOML | 14 | 264 | 223 |
| Systemd | 10 | 222 | 205 |
| YAML | 12 | 182 | 168 |
| JavaScript | 1 | 172 | 148 |
| nftables | 1 | 26 | 16 |
| **Total** | **550** | **200,672** | **163,992** |

### Release checkpoint

The December 22 publication introduced changes across 15 files,
with 906 insertions and 42 deletions relative to its parent
revision `6cd0e0e3`.

- Ollama-backed Nomic embedding defaults.
- Installer timezone and locale configuration.
- Network time synchronization and compressed swap support.
- Intel graphics firmware and processor microcode.
- AppArmor packages and a dedicated host firewall.
- Installer-controlled SSH access.
- Verified Ollama peer authorization and cleanup.

### Automated regression evidence

| Suite | Passed | Failed | Ignored or skipped |
|---|---:|---:|---:|
| Rust workspace | 1,776 | 0 | 4 |
| Python runtime | 1,892 | 0 | 29 |
| Python build | 445 | 0 | 6 |
| **Total** | **4,113** | **0** | **39** |

One additional Model Exporter integration test was explicitly
deferred because it requires a systemd-managed state directory.

The runtime and build suites used isolated Python module processes.
The build regression used an isolated PyYAML extraction and a
compiled artifact planner.

Step 0173C-G separately passed 17 TCP packet tests covering
IPv4, IPv6, localhost, SSH selection, Open WebUI access controls,
Ollama authorization, policy reload and peer revocation.

### Declared offline artifacts

| Component | Source archive | SHA-256 prefix |
|---|---|---|
| open-webui | `open-webui-v0.13.5-slim.tar` | `223f152d7ffc929f` |
| pgvector | `pgvector-pg17.tar` | `18cbe7c5ea56792b` |
| tika | `tika-3.3.3.0.tar` | `888715bf884c6963` |
| searxng | `searxng-amd64.tar` | `5e28f09101e87924` |
| nomic-embed-text | `nomic-embed-text-ollama.tar` | `c7c5ab21092400fe` |

The prefixes above come from the published artifact manifests.
This census does not establish local archive availability or
independently verify archive contents.

### Measurement methodology

The scanner reads Git objects at the measured revision. It excludes
untracked files, symlinks and working-tree changes. The count of
tracked Git files includes all blob entries. The language tables
use regular files with the following selected extensions.

`.js, .json, .md, .nft, .py, .rs, .service, .sh, .socket, .target, .timer, .toml, .yaml, .yml`

Physical line counts include comments and blank lines.
Function and test counts use regular-expression approximations.
Test-related files are identified by test directories and naming
conventions. Git history is counted from the measured revision.

- Symlink entries excluded from language totals: 0
- Shallow repository: false

The December scanner includes nftables and additional systemd
file types. Historical November measurements remain unchanged.
A like-for-like recount is required for exact growth comparisons.

### Deployment status

Source publication and automated verification are complete for
this checkpoint. The next ISO build and physical appliance
verification remain pending.

## December 23, 2026 — Document suite and ISO preparation checkpoint

- Measured revision: [`9e77cbe3`](https://github.com/vishwanath2702/Debian-AI-Appliance/commit/9e77cbe343e93c2da39a3bcf98ac6f4a4aaae2f8)
- Measurement time (UTC): `2026-12-22T19:02:40+00:00`
- Scope: implementation commit before documentation publication.
- Tracked Git blob entries: 602
- Reachable Git commits: 876

### Desktop package inventory

| Measurement | December 22 | December 23 | Change |
|---|---:|---:|---:|
| Direct desktop package entries | 76 | 91 | +15 |

The additional packages cover LibreOffice Writer, Calc, Impress
and Draw, KDE integration, offline help, Okular, PDF Arranger,
English spell-checking and document compatibility fonts,
including Kannada and Devanagari support.

### Dependency simulation

| Measurement | Result |
|---|---:|
| Additional packages including dependencies | 143 |
| Estimated download | 148.4 MiB |
| Estimated gross installed size | 548.5 MiB |
| Package removals | 0 |
| Package upgrades | 0 |

The simulation used the preserved Pragna filesystem package
status and the development machine's available APT metadata,
with recommended packages disabled. These estimates do not
measure the final compressed ISO size or idle memory usage.

### Regression verification

| Suite | Passed | Failed | Ignored |
|---|---:|---:|---:|
| Registry | 87 | 0 | 0 |
| Engine | 905 | 0 | 4 |
| **Total** | **992** | **0** | **4** |

These targeted results are recorded separately from the
December 22 full regression checkpoint.

### SSH and ISO preparation

The ISO workflow now uses permission-aware filesystem helpers
when masking SSH units and removing generated host keys.
Five SSH regression tests were added.

The previous SquashFS inspection verified both SSH masks,
the absence of generated host keys and the presence of the
installer binaries. WhichLLM provenance verification passed
for all 1,172 runtime files.

Final ISO packaging stopped because the development output
directory was group-writable. Its permissions were corrected
from 0775 to 0755 on the development host. This host adjustment
is separate from the tracked source changes.

### Measurement methodology

Git inventory counts use git ls-tree and git rev-list against
the implementation revision. Desktop entries are counted from
the corresponding YAML manifest. Regression results use the
Step 0180-H isolated test reports.

### Deployment status

The updated document suite awaits consolidated ISO generation,
filesystem verification and physical laptop testing.

## December 24, 2026 — Retrieval and isolated regression

Step 0200-D3A measured the development worktree based on `d5b734c6`
before this documentation update. The runner found 909 engine tests
and six cleanup tests requiring approval. Its inventory checks and
aggregate counts were updated before both isolated suites ran again.

| Primary suite | Passed | Failed |
|---|---:|---:|
| Rust including 128 main CLI tests | 1,056 | 0 |
| Python runtime | 1,904 | 0 |
| Python build | 445 | 0 |
| **Total** | **3,405** | **0** |

Rust took 28 seconds and Python took 69 seconds. The December 22
workspace run covered a different selection of tests.

The runtime reported 23 skip events, including one class-level skip.
Supplemental namespace-root checks overlapped primary coverage and
produced 82 passes and three skips, excluded from the total.
The runner separately flagged one restricted Rust test, six privileged
cleanup tests and two cross-UID Python tests as deferred.

### Evidence from the preceding laptop image

For three depots on pages 1, 18 and 40 of `Pragna-0191.pdf`, the saved
passages contained two of six required codes. In Step 0199-L2C, global
phrase ranking and balanced ranking each found five codes. Prioritising
requested record labels recovered all six in six passages across all
seven indexed copies of the same document.

This SQL experiment measured code coverage. The new application path
still needs checks for answer accuracy, citations and elapsed time.
