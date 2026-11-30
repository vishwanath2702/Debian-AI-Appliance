# Loom / DAIA Repository Testing Playbook

**Status: active development — November 18, 2026.** This is a tester-oriented guide, not a released or fully validated installation procedure. The first appliance is DAIA/Pragna. Other Loom appliance families are planned.

## 1. What you need

- An **amd64** Linux development host with sufficient disk space, a USB drive or spare test disk, and any network access needed to obtain approved missing assets.
- Git, Rust/Cargo, and Debian ISO/build utilities required by the repository. Check the actual host and asset prerequisites before building:

  ```bash
  bash builder.sh prepare laptop
  ```

- The **pinned Debian 13.8.0 (Trixie) amd64 netinst ISO** and its signed release evidence. The November 18 development-desktop checkpoint verified the previous Debian 13.7.0 source ISO. The November 28 Step 1565 checkpoint verified the current Debian 13.8.0 source ISO's checksum and Debian signature provenance; do not substitute an arbitrary matching filename.
- Separately available offline payload artifacts, including the required Ollama archive, Open WebUI, PostgreSQL/pgvector and Apache Tika images, and WhichLLM components. A Git clone alone does **not** supply all large artifacts.

**Safety:** Use a dedicated test disk or VM. The installer can erase selected storage. Back up important data and confirm the target disk before any destructive step. Never test installation on your only copy of important data.

## 2. Online preparation and offline asset verification

1. Clone the repository: `git clone https://github.com/vishwanath2702/Debian-AI-Appliance.git` and enter the directory.
2. Record the exact commit: `git rev-parse HEAD`.
3. Run `bash builder.sh prepare laptop` to inspect required tools, source ISO, offline payload assets, and relevant verification results **without building an ISO**.
4. Supply missing host tools or offline artifacts through trusted, independently verified sources. Review the preparation report before deciding whether to acquire anything.
5. The laptop build entry point uses a pinned Debian 13.8.0 source. If that ISO is absent, the implemented Debian acquisition gate requires signed release evidence and **explicit consent for that invocation**. Do not assume the command may download other missing artifacts: their automatic acquisition is not yet implemented.
6. Preserve verified downloads and evidence for reuse. Keep disposable build workspaces separate, and review available disk space before any build.

The November 18, 2026 preparation checkpoint **passed on the development desktop**: host prerequisites, pinned Debian source verification, offline Rust resolution, and required local payload asset checks. This is not a fresh-clone or laptop-hardware certification, and it does not establish a fully offline build guarantee.

## 3. Build the laptop ISO

After reviewing preparation results and obtaining **separate explicit approval for the build**, the intended public entry point is:

```bash
bash builder.sh build laptop
```

The builder now includes a laptop preparation and pinned Debian source acquisition gate. **The complete build path has not yet been validated end to end at this checkpoint.** Do not treat successful preparation, a successful command exit, or an existing ISO filename as proof that the intended laptop profile, payload, boot menu, and installer are correct.

For each build, capture visible timestamped stage progress in the invoking terminal, with contemporaneous logs where practical. Record the exact command, exit status, Git commit, profile, source ISO checksum, output ISO path and SHA-256 checksum, and relevant build logs. Do not silently download artifacts, install host packages, or overwrite existing ISO candidates without deliberate authorization.

## 4. Live USB smoke test — non-destructive first

1. Verify the generated ISO checksum before writing it to a USB device.
2. Carefully identify the USB target; writing an image to the wrong device destroys data.
3. Boot the test computer from USB and look for the **Try DAIA Live** and **Install DAIA** options. These are validation targets; report missing or broken options.
4. Choose **Try DAIA Live** first. Check desktop/session startup, keyboard, display, storage visibility, Wi-Fi/Ethernet, Bluetooth where available, and basic hardware detection.
5. Record whether the machine uses UEFI or Legacy BIOS, and whether boot succeeds with its default graphics drivers. An RTX machine using Nouveau is a **future compatibility test**, not a confirmed result.

A successful live boot does not prove the installer or persistent services work.

## 5. Installation test — dedicated test disk only

After backups and target-device confirmation, exercise the Rust installer: hardware check, identity, administrator/root credentials, appliance profile, content sources, storage review, destructive confirmation, installation, and first boot. Record any unexpected navigation, partitioning, bootloader, or network behavior.

On the installed laptop, verify the expected Ollama, PostgreSQL 17/pgvector, Apache Tika, and Open WebUI functionality. **Reboot at least once**, then confirm that configured services and data recover as intended without manual container starts. Record failures and logs; persistence after a real reboot remains under test.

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

## 7. Current verification boundaries

- The November 18 development-desktop preparation and pinned Debian source verification passed; the scoped changes were committed and pushed as `162a59a4`.
- The public laptop builder now has preparation and consent-gated pinned Debian acquisition, but **a new complete ISO build is not yet verified**.
- Automatic acquisition of other missing offline application artifacts is not implemented; verified local copies are still required.
- Physical laptop Live USB boot, installation, application integration, and post-reboot persistence/recovery remain separate test milestones.
- RTX/Nouveau compatibility and other Loom appliance profiles are outside the confirmed laptop validation scope.

See the repository [README](../../README.md) for project scope and status. Update this playbook as the public build interface and physical laptop test results are verified.

## November 23, 2026 — Pragna documentation checkpoint

The SearXNG source-control checkpoint is `cb27b8df`.
Selected automated verification passed 599 tests across 51 suites.

Before declaring the integration deployment-verified, build a
new ISO only after explicit approval, then test Live USB boot,
installation, networking, firstboot completion, SearXNG search,
Open WebUI, PostgreSQL/pgvector, Tika, and recovery after reboot.

Verify that internal RAG isolation is maintained and that
web-search access does not bypass the intended trust boundary.

Repository tests and local offline-archive presence are not
substitutes for installed-laptop verification.

## Consolidated isolated regression commands

The November 2026 consolidated regression commands supersede
earlier ad hoc commands for equivalent test coverage.

Run from the repository root as an ordinary development user.

### Rust regression

    python3 -B -u engine/test-isolated.py

The default mode exercises the engine library, namespace
ownership tests, trusted IPC, selected integration targets,
worker peer authentication, restricted model importer, and
the complete main DAIA CLI unit-test suite.

Step 1572A recorded 901 unique Rust test passes, zero failures
and one explicitly deferred test. This historical count does
not include the subsequently added main CLI regression.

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

The November 2026 source inventory consists of:

- 193 runtime Python test modules.
- 190 ordinary runtime modules.
- Three primary namespace-root runtime modules.
- Four supplemental namespace-root runtime modules.
- 40 build Python test modules.
- 39 ordinary build regression modules.
- One privileged cleanup module with five deferred tests.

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

The five privileged build-cleanup tests require separate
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
- Complete graphical installation and reboot.
- Intel Wi-Fi firmware and KDE network management.
- Bluetooth and supported USB network adapters.
- Open WebUI and local Ollama.
- PostgreSQL 17 and pgvector integration.
- Apache Tika document extraction.
- SearXNG web search.
- RAG retrieval and internal data isolation.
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
