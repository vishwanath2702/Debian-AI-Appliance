# Loom — Testing and Validation Playbook

Use this guide to see what has already passed on Pragna and what to
check when the source, build host, artifacts or hardware change.
See the [software stack](../pragna/software-stack.md) for service
details and the [engineering census](../project-census.md) for counts.

## 1. Verification record

An earlier Pragna ISO was built and installed on the test laptop.
The operator reported a successful installation and reinstall.
The exact image checksum was not recorded in this checkpoint.

### December 24, 2026

Step 0200-D3A passed both isolated runners with 3,405 primary passes
and zero failures. See the [census](../project-census.md) for scope
and deferrals. The candidate ISO still needs physical validation.

### December 22, 2026

| Scope | Evidence | Result |
| --- | --- | --- |
| Source at `2ea29142` | Steps 0174-R1 and 0174-R2 | 4,113 regression passes, zero failures, 39 ignored or skipped |
| Firewall at the same source checkpoint | Step 0173C-G | 17 separate TCP checks passed in isolated network namespaces |
| Debian source at `6486426d` | Step 0178 | Debian 13.8.0 amd64 netinst checksum and signed provenance verified |
| Offline payloads | Steps 0178-A and 0178-B | All five archives matched the published SHA-256 values after three were reconstructed locally |
| Development desktop | Step 0178-C | Host provisioning and build permissions passed with system Rust and Cargo 1.99.1 and PyYAML 6.0.2 |

The regression total combines 1,776 Rust passes, 1,892 runtime Python
passes across 196 modules and 445 build Python passes across 47 modules.
One additional Model Exporter test, `systemd_worker_state_staging_lifecycle`,
was deferred because it needs a systemd-managed state directory.

The Python runs used separate processes per module. Build tests used
a compiled artifact planner and isolated PyYAML. The packet tests used
real TCP connections with simulated Docker identities. Their 17 passes
are separate from the regression total.

**Still pending for the hardened revision:** build a new ISO, record
its checksum and validate it on the laptop. Test real Docker connectivity,
firewall startup, document retrieval and recovery after reboot. Record
each result against that image. Other appliance profiles and RTX/Nouveau
compatibility remain outside this checkpoint.

## 2. Prepare a future test

Use a Debian 13 amd64 host, Git and a normal account with sudo access.
Allow space for the source ISO, archives, workspace and output. Follow
the [README](../../README.md#building-pragna) for first-time setup.

From the repository root, record the revision and inspect prerequisites.

```bash
git rev-parse HEAD
git status --short
bash builder.sh prepare laptop
```

Preparation diagnoses missing tools and assets without starting a build.
For an existing archive mismatch, preserve the original and compare it
with the pinned manifest. Accept a replacement only after its full digest
matches. Keep the Debian signature evidence with the source ISO.

## 3. Build and identify the test image

Obtain separate build approval before running the following command.

```bash
bash builder.sh build laptop
```

The builder can use sudo to refresh APT indexes, configure backports,
install host dependencies and clean eligible build workspaces. It can
acquire the pinned Debian image and signed evidence, reuse verified
local files and download missing Ollama, WhichLLM, container and
embedding assets. Plan for network access on a fresh host.

Record the command, revision, profile, UTC timestamp, exit status,
build log, source checksum and output path under `output/`. Save
`ISO_VERIFIED_BYTES` and `ISO_VERIFIED_SHA256` with the image.
Verify that checksum before writing the USB. Back up important data
and use a dedicated test disk.

## 4. Live USB smoke test — non-destructive first

1. Verify the generated ISO checksum before writing it to a USB device.
2. Carefully identify the USB target. Writing an image to the wrong device destroys data.
3. Boot the test computer from USB and look for the **Try DAIA Live** and **Install DAIA** options. These are validation targets; report missing or broken options.
4. Choose **Try DAIA Live** first. Check desktop/session startup, keyboard, display, storage visibility, Wi-Fi/Ethernet, Bluetooth where available, and basic hardware detection.
5. Record whether the machine uses UEFI or Legacy BIOS, and whether boot succeeds with its default graphics drivers. An RTX machine using Nouveau is a **future compatibility test**, not a confirmed result.

A successful live boot does not prove the installer or persistent services work.

## 5. Installation test — dedicated test disk only

After backups and target-device confirmation, exercise the Rust installer: hardware check, identity, administrator/root credentials, appliance profile, content sources, storage review, destructive confirmation, installation, and first boot. Record any unexpected navigation, partitioning, bootloader, or network behavior.

On the installed laptop, verify the expected Ollama, PostgreSQL 17/pgvector, Apache Tika, and Open WebUI functionality. **Reboot at least once**, then confirm that configured services and data recover as intended without manual container starts. Record failures and logs.

Do not treat successful model import, successful ISO creation, and successful post-reboot recovery as interchangeable results.

## 6. Report reproducible findings

Open a GitHub issue with:

- Git commit and exact ISO checksum
- Host hardware (CPU, RAM, GPU, storage, network adapter), firmware boot mode
- Build profile, base ISO version/checksum, offline artifact versions
- Expected versus actual behavior; precise reproduction steps
- Sanitized command output, build logs, boot errors, or relevant systemd journal excerpts
- Whether the issue occurs in Live mode, during installation, on first boot, or after reboot

**Never publish passwords, private keys, authentication tokens, personal files, or database secrets.** Review logs before attaching them.

## 7. Repeatable regression procedures

Run the following commands as an ordinary user from the repository root
when the relevant components change. These are the repository's isolated
test entry points. Record their actual coverage separately from the
December workspace and per-module runs.

### Rust regression

    python3 -B -u engine/test-isolated.py

The default mode exercises the engine library, namespace
ownership tests, trusted IPC, selected integration targets,
worker peer authentication, restricted model importer, and
the complete main DAIA CLI unit-test suite.

### Targeted main CLI regression

    python3 -B -u engine/test-isolated.py --cli-only

This mode uses the same isolated, nonroot, offline Bubblewrap
environment as the complete Rust regression.

It discovers and executes the complete main CLI test suite,
including all five Model Exporter build-selection tests.
Discovery and successful execution inventories must agree.
Failed, ignored, filtered, or missing CLI tests prevent a PASS.

The default Rust regression also executes this suite and
includes its unique passes in the combined Rust total.

No Model Exporter service or privileged operation is started
by these tests. The Pragna laptop build excludes both exporter
release executables while retaining the implementation for
future explicitly selected use.

### Python regression

    python3 -B -u engine/test-isolated.py --python-only

Python mode uses the existing Bubblewrap sandbox, a private
writable fixture copy, the offline Rust toolchain and the
actual artifact planner for staging verification.

Primary namespace-root execution is required by:

- test_openwebui_trusted_imports.py
- test_searxng_config_trusted.py
- test_tika_trusted_imports.py

These tests exercise trusted root-owned paths. Their validators
must not be relaxed to allow ordinary user-owned fixtures.

Supplemental namespace-root execution is required by:

- test_openwebui_rag_provision.py
- test_pgvector_archive.py
- test_pgvector_registration.py
- test_pgvector_shutdown.py

Primary namespace-root results contribute to the primary
runtime total. Supplemental execution overlaps ordinary
execution and must be reported separately.

Class-level unittest skip events are not executed individual
tests. Report these separately from successful test counts.

The runner requires Bubblewrap, system Python, PyQt6,
the existing offline Rust toolchain and dependency cache,
and adequate private SSD scratch storage.

Do not automatically install missing dependencies or weaken
the isolation boundary to achieve a passing result.

### Administrative verification boundary

The isolated runner must not invoke host sudo, install host
packages, start host services, access production Docker state,
mount host filesystems or build an appliance ISO.

The six privileged build-cleanup tests require separate
approval and disposable development fixtures.

Two cross-UID Python ownership tests require a suitable
isolated identity mapping and remain deferred.

The restricted readonly Ollama Modelfile Rust test remains
explicitly deferred.

Deferred tests must not be counted as passed.

### Pragna laptop acceptance checklist

After explicit ISO build approval and installation on the
designated Pragna test laptop, verify:

- UEFI and Legacy BIOS boot where applicable.
- Live USB operation.
- Install DAIA welcome-screen progression.
- Complete the Rust installation wizard and reboot.
- Selected timezone, locale, time synchronization, ZRAM and AppArmor.
- SSH off by default and enabled only on an opt-in installation.
- Firewall startup before networking and correct Docker connectivity.
- Local WebUI access and blocked unsolicited remote access on port 3000.
- Authorized Ollama access, peer reload and denial of new connections after revocation.
- Index a disposable document with a unique phrase using Nomic embeddings.
- Confirm retrieval cites the correct passage and survives reboot.
- Confirm private document retrieval works with web search disabled.
- Intel Wi-Fi firmware and KDE network management.
- Bluetooth and supported USB network adapters.
- Open WebUI and local Ollama.
- PostgreSQL 17 and pgvector integration.
- Apache Tika document extraction.
- SearXNG web search.
- RAG retrieval and internal data isolation.
- Time PDF indexing separately from the first token and completed answer.
  Record cold and warm runs with the same model and settings.
- Compare Aster North, Ember East and Jasmine West in `Pragna-0191.pdf`.
  Check the current and superseded codes against pages 1, 18 and 40.
  Inspect the cited passages and confirm the model leaves driver names
  unspecified. Repeat with an unrelated document and a single-name query.
- Manual model and RAG selection.
- Automatic GGUF model-name suggestion.
- Existing Ollama model-name collision rejection.
- Interrupted model import and recovery.
- User-visible collision and recovery messages.
- Model Exporter disabled in the appliance profile.

Use disposable test models for collision and recovery checks.
Never overwrite an existing user model.

DAIA importer locking does not serialize independent
Ollama clients.

Source regression success does not establish successful
physical installation or live service integration.

### Guarded publication workflow

1. Verify the branch and local Git HEAD.
2. Verify the remote GitHub HEAD.
3. Confirm an empty staging area.
4. Preserve unrelated working-tree changes.
5. Test proposed edits inside a private isolated environment.
6. Publish only successfully verified candidate edits.
7. Verify unrelated source and production payload integrity.
8. Document failures and explicitly deferred verification.
9. Retain reports under /tmp and important checkpoint evidence
   in the private ~/.loom-checkpoints directory.
10. Obtain separate approval before Git commit and push.
11. Obtain separate approval before appliance ISO creation.

Checkpoint recovery must verify recorded source hashes and
Git inventory. Missing temporary reports alone must not
cause previously completed tests to be repeated.
