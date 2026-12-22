![Loom weaving shuttle logo](branding/loom-shuttle.png)

# Loom

Loom is a Rust-based platform for building purpose-built Debian systems. Its first appliance, **Pragna** (Debian AI Appliance, or DAIA), turns a laptop into a local AI workstation with KDE Plasma, Ollama and Open WebUI.

[Build Pragna](#building-pragna) · [Software stack](docs/pragna/software-stack.md) · [Engineering census](docs/project-census.md) · [Testing and validation](docs/testing/repository-testing-playbook.md)

## Why Loom?

A working AI laptop needs more than a model. It needs hardware support, an operating system, a way to manage models and a way to connect applications without exposing private services on the network. Loom brings those decisions into the build so students and developers can inspect them, reproduce them and test a fresh installation.

## What can Loom build?

**Pragna is the active laptop build.** The other four appliances are design proposals. They have no released ISOs in this project.

| Appliance | Purpose | Stage |
| --- | --- | --- |
| **Pragna** · DAIA | Local AI, model management and document retrieval | Active development and hardware testing |
| **Sanchari** · Wanderer | Offline maps, reference material, navigation and software-defined radio reception | Planned |
| **Nidhi** · Storage | File sharing and storage management | Planned |
| **Raksha** · Security and networking | Authorized security assessment, public-source research, digital forensics and network services | Planned |
| **Sharan** · ಶರಣ | Backup, recovery, boot repair and appliance rebuilding from a minimal Live USB | Planned |

## One engine. Many appliances.

Loom's Rust engine coordinates package selection, build planning and installation. Appliance profiles and manifests describe the packages, services and offline files each system needs. Integration scripts connect the engine to Debian's packaging, boot and system management tools.

Each appliance should work independently. Pragna uses Docker, Ollama and Open WebUI. Other appliances can choose different components while sharing the installer, hardware support and recovery conventions.

## Pragna — the first Loom appliance

Pragna targets **Debian 13 (Trixie) on amd64** with KDE Plasma. The laptop profile supports CPU-based inference. The installer lets you choose the locale, keyboard, timezone and remote access settings.

| Task | How Pragna handles it |
| --- | --- |
| Chat locally | Open [Open WebUI](http://localhost:3000) on the installed laptop. Ollama runs the selected local model. |
| Choose a model | WhichLLM helps assess hardware fit. Model Manager supports importing, inventory and benchmarking. You choose the model. |
| Ask about documents | Apache Tika extracts text. With embeddings enabled, new installations use Ollama's `nomic-embed-text:latest`. PostgreSQL 17 and pgvector store and retrieve related passages. |
| Search the web | SearXNG queries external search providers. The current configuration uses result snippets and requires connectivity. |

The [Pragna software stack](docs/pragna/software-stack.md) explains the services, firmware, memory management and first-boot defaults. Existing Open WebUI databases can retain earlier settings.

## Building Pragna

Use a **Debian 13 amd64** build machine with Git, a normal user account with `sudo` access, network access for the first build and room for the source ISO, application archives, working files and output image. Run the following commands from a terminal.

> **Before you build**
>
> The build can refresh APT indexes, configure Debian backports, install host dependencies and download missing files. It uses `sudo` for privileged operations and can remove eligible earlier Loom build workspaces. Keep anything you need outside those workspaces. Run the builder as your normal user.

```bash
git clone https://github.com/vishwanath2702/Debian-AI-Appliance.git
cd Debian-AI-Appliance
bash builder.sh build laptop
```

Already cloned the repository? Run only the last command from its root.

A successful build writes **`output/daia-laptop-YYYYMMDD-HHMMSS.iso`** using a UTC timestamp. Record the reported `ISO_VERIFIED_SHA256` and `ISO_VERIFIED_BYTES` alongside the image. Building the ISO leaves installation for a separate step.

### Check prerequisites without starting a build

From the repository root, run the optional diagnostic command.

```bash
bash builder.sh prepare laptop
```

It checks tools, local assets, integrity metadata, Debian source provenance and offline Rust dependency resolution. It can report missing prerequisites on a fresh checkout. The build command handles provisioning and acquisition.

## How the build process works

1. **Prepare the host.** Loom checks Debian and the system toolchain, resolves [host dependencies](build/host-dependencies.json) and prepares the workspace.
2. **Verify Debian.** The laptop profile pins the [Debian 13.8.0 amd64 netinst image](build/debian-release.json). Loom checks its SHA-256 digest and signed Debian release evidence.
3. **Gather application files.** Loom looks for reusable local artifacts and can acquire Ollama, WhichLLM, container images and the embedding model. It also prepares locked Rust dependencies.
4. **Build and check the ISO.** Loom runs the preparation and permission checks, creates a fresh workspace, builds the image and checks its ISO9660 descriptor, size and checksum.

If an existing archive fails verification, preserve it for diagnosis. Compare it with the published manifest before retrying. Changing a pinned digest to match an unexpected file defeats the check.

## Offline operation and recoverability

Once the required models and services are available locally, Pragna can run local inference and document retrieval offline. Web search and initial acquisition of missing software require network access.

Loom aims to make the operating system replaceable while preserving user data, models and configuration. Back up those files before reinstalling. Full recovery across appliances remains a design goal. Sharan is planned as an independently bootable recovery environment that starts with read-only inspection and requires confirmation before destructive operations.

## Security and network architecture

- **Remote login is off by default.** Select the SSH checkbox during installation to enable the SSH service and allow new connections on TCP port 22.
- **Host input uses a default-drop policy.** The dedicated nftables table covers IPv4 and IPv6. It allows loopback, established and related traffic, DHCP replies and ICMP. Docker manages forwarding and network address translation separately.
- **Open WebUI uses a private bridge to Ollama.** A helper verifies the registered container and authorizes its bridge interface, source address and gateway. Revocation blocks new connections from that peer.

The [desktop package manifest](engine/registry/package-manifests/desktop.yaml) includes AppArmor and its utilities. Verify profile enforcement, service startup and network isolation on the installed laptop.

## Package version policy

The current laptop build pins the Debian source image and selected application artifacts. Loom can use Debian backports for the host Rust toolchain.

The broader policy design allows each appliance to choose **Stable**, **Stable + Backports**, **Latest Compatible** or **Experimental** packages. These four choices are planned policy options. They are not all selectable in today's laptop build.

## Engineering and verification

The [December 22, 2026 census](docs/project-census.md) measures [source revision `2ea29142`](https://github.com/vishwanath2702/Debian-AI-Appliance/commit/2ea291421c36253153636f2fc92048634608eae4).

| Measure | Result |
| --- | ---: |
| Commits reachable from the measured revision | 872 |
| Tracked files | 602 |
| Physical lines across 550 selected files, including documentation and configuration | 200,672 |
| Direct desktop package entries | 76 |
| Regression tests passed | 4,113 |
| Regression tests skipped or ignored | 39 |
| Additional systemd integration test deferred | 1 |
| Separate isolated TCP packet tests passed | 17 |

**Physical validation is pending for this revision.** The next ISO still needs boot, installation, hardware, service, retrieval and recovery checks on the target laptop. Follow the [testing and validation playbook](docs/testing/repository-testing-playbook.md) and the [physical validation checklist](docs/pragna/software-stack.md#physical-laptop-validation-pending).

## Documentation

| Start here | What you'll find |
| --- | --- |
| [Pragna software stack](docs/pragna/software-stack.md) | Components, service endpoints and installation choices |
| [Engineering census](docs/project-census.md) | Dated measurements, test results and artifact inventory |
| [Testing and validation](docs/testing/repository-testing-playbook.md) | Completed checks, repeatable tests and laptop acceptance criteria |
| [Architecture index](docs/architecture/README.md) | Design documents and subsystem references |
| [Product overview](docs/architecture/loom-daia-product-overview.md) | How Loom builds an appliance |
| [Capability inventory](docs/architecture/loom-daia-capability-inventory.md) | Implementation and verification status |
| [Naming conventions](docs/architecture/appliance-naming-conventions.md) | Appliance families and codenames |
| [Technical glossary](docs/glossary.md) | Terminology and a guarded hardware benchmark example |

## Our vision

**One Loom engine. One shared installation foundation. Many independent appliances.**

A student should be able to build a useful system, understand what went into it and rebuild it when the hardware or the task changes.
