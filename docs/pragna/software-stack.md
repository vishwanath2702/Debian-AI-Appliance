# Pragna software stack

Pragna is a Debian-based, local-first AI workstation appliance
built using Loom.

The December 24 candidate builds on `d5b734c6`. Both isolated test
suites passed. The earlier laptop ISO predates these changes.
The new image still needs a build and physical validation.

See the [engineering census](../project-census.md) for measurements
and verification results.

## Operating system and desktop

### Debian 13 (Trixie)
Debian is the Linux operating system on which Pragna is built.
It supplies the core system, security updates, package repositories,
and compatibility foundation for the appliance.

### KDE Plasma
KDE Plasma provides Pragna's graphical desktop. It gives users
windows, application launchers, system settings, and a familiar
environment for everyday computing and AI applications.

### Offline document readers and editors

Pragna includes desktop applications for reading, creating and
editing documents without requiring a cloud account.

| Application | Purpose |
|---|---|
| LibreOffice Writer | Word processing, including ODT and DOCX |
| LibreOffice Calc | Spreadsheets, including ODS, XLSX and CSV |
| LibreOffice Impress | Presentations, including ODP and PPTX |
| LibreOffice Draw | Diagrams and basic PDF editing |
| Okular | PDF reading, highlighting and annotation |
| PDF Arranger | Merge, split, rotate and reorder PDF pages |
| Kate | Plain text and source editing |

LibreOffice includes KDE integration, English offline help and
English spell-checking. Liberation, Carlito and Caladea provide
alternatives for common document fonts. Noto, Kannada and
Devanagari font packages extend multilingual document support.

The desktop manifest does not configure these applications to
start automatically. Complex Microsoft Office formatting,
macros and PDF editing may require separate compatibility checks.

Desktop editing and document retrieval serve different purposes.
Users can prepare files locally before submitting them to
Open WebUI for extraction and retrieval.

### NetworkManager and Plasma NM
NetworkManager manages wired and wireless network connections.
Plasma NM integrates those controls into KDE so users can select
Wi-Fi networks and manage connections from the desktop.

### Debian firmware packages
Firmware provides low-level code needed by supported hardware,
including some Wi-Fi and Bluetooth devices. Pragna includes
firmware support to improve hardware compatibility, although
individual devices still require testing.

### APT and Debian backports
APT installs, updates, and manages Debian software packages.
Backports can provide selected newer packages while retaining
Debian stable as the operating-system foundation. Availability
and use of backports depend on the build configuration.

### SDDM
SDDM is the graphical login manager used with KDE Plasma.
It presents the login screen and starts the selected desktop
session.

### Time synchronization and localization

Pragna includes `systemd-timesyncd` for network time synchronization,
`tzdata` for timezone definitions and `locales-all` for locale data.

The installer supports timezone selection and writes the selected
timezone into the installed system. Locale configuration uses
`/etc/locale.conf`. The installer includes `Asia/Kolkata` as the
timezone choice associated with India.

### Memory management

`systemd-zram-generator` supplies support for compressed swap in RAM.
The target configuration and actual swap capacity should be checked
after installation on the laptop.

### Intel hardware support

The desktop manifest includes `intel-microcode`,
`firmware-intel-graphics` and `firmware-iwlwifi` for supported Intel
processors, integrated graphics and wireless adapters.

### Audio and Bluetooth

PipeWire and WirePlumber manage desktop audio. BlueZ and BlueDevil
provide Bluetooth integration, including support for compatible
audio devices.

### AppArmor

The manifest includes AppArmor and its administration utilities.
Profile availability and enforcement must be checked on the
installed appliance.

## Appliance construction and installation

### Loom
Loom is the Rust-based appliance builder. It combines package
definitions, configuration, services, installation workflows,
and reusable capabilities to construct Pragna and other planned
Debian appliances.

### Rust
Rust is the programming language used for Loom's engine and
installation wizard. Its type and memory-safety features support
the development of reliable system-management software.

### Ratatui 0.29
Ratatui is the terminal user-interface library used by the
installation wizard. It renders interactive screens without
requiring a graphical desktop to be running.

### Crossterm 0.28
Crossterm handles terminal input and interaction for the
installer, including keyboard events and terminal behavior.
It works alongside Ratatui.

### Loom TUI crate
This project component implements the installation wizard's
screens, navigation, and user interaction. It is internal Loom
software rather than a separate third-party application.

### Loom application crate
The application crate coordinates installer state and
configuration, connecting user decisions with the underlying
installation workflow.

### Loom model crate
The model crate defines the data structures used to represent
appliance identity, configuration, and other installation inputs.

### Loom installation engine
The installation engine plans and executes the work needed
to install the selected appliance. Its implementation and
verification are separate from the terminal interface.

### Host dependency provisioning

The laptop build starts with `bash builder.sh build laptop`.
Loom checks the build host and provisions declared prerequisites
before acquiring Debian evidence and appliance payloads.

Host dependencies include `mmdebstrap` and `python3-yaml`.
These support filesystem construction and YAML-based artifact
management on the development machine.

### Installation choices

The installer collects localization, appliance identity,
administrator credentials, profile, content and storage choices.
The review screen presents the configuration before installation.

Remote SSH access is an explicit installer choice and is disabled
by default.

## Local AI and model management

### Ollama
Ollama runs AI models locally on Pragna. It supplies model
inference to applications such as Open WebUI and can operate
without a cloud AI service when the required models are present.

### Open WebUI
Open WebUI is the browser-based interface for interacting with
local AI models. It supports conversations and document-related
workflows and connects to services such as Ollama and Pragna's
retrieval infrastructure.

### DAIA Model Manager
Model Manager is Pragna's graphical tool for working with local
AI models. Its development includes importing, inventory
management, and benchmarking so users can manage models without
relying entirely on terminal commands.

### WhichLLM
WhichLLM helps assess whether AI models are suitable for the
available hardware. Its role is advisory: users retain control
over model selection rather than having models chosen
automatically.

### GGUF
GGUF is a model-file format, not a running service. It is
important to Pragna because the model importer supports
portable GGUF model files for local use and transfer.

## Documents, knowledge retrieval, and web search

### PostgreSQL 17
PostgreSQL is a relational database system. Pragna uses it as
persistent storage for its document-retrieval infrastructure,
rather than treating all knowledge data as disposable
container state.

### pgvector
pgvector is a PostgreSQL extension that stores and searches
numerical vectors. It supports similarity searches used to
find document passages related to a user's question.

### Apache Tika 3.3.3.0
Apache Tika extracts text and metadata from documents.
It helps turn supported document formats into content that
can be processed for indexing and retrieval.

### nomic-embed-text
nomic-embed-text is an embedding model supplied as an offline
Ollama artifact. It converts text into numerical representations
that can be compared during semantic document retrieval.

### Embedding configuration

When the embedding-model feature is enabled, new Open WebUI
installations receive the following defaults.

| Setting | Value |
|---|---|
| Embedding engine | `ollama` |
| Embedding model | `nomic-embed-text:latest` |
| Ollama endpoint | Verified internal bridge gateway |
| Vector storage | `pgvector` |
| Document extraction, when enabled | Apache Tika |
| Embedding batch size / concurrent requests | 16 / 2 |
| Chunk size / overlap | 1,024 / 100 |
| Hybrid search / keyword weight | Enabled / 0.5 |
| Top K / reranker limit | 6 / 10 |
| Full context / full-text threshold | Off / 50,000 characters |
| Built-in tools | Off by default |
| File upload, file context and citations | On by default |

With embeddings enabled, new installations disable automatic titles,
tags, follow-ups and rewriting of retrieval and web search queries.
The web search feature remains separately configurable.

Ollama embedding batches share an HTTP session within one operation.
The session closes when the operation ends.

For explicit comparisons, native hybrid retrieval can search separately
for two to four names in a single file collection. Quote each name for
more reliable recognition. The selector favours uppercase labels mentioned
in the question and takes turns selecting passages for each name.
If a name has no matching passage, ordinary retrieval resumes.

Open WebUI retains persistent configuration. Existing application
databases can therefore retain earlier administrator selections.
Document retrieval quality and indexing behaviour require separate
calibration against representative documents.

### SearXNG
SearXNG is a metasearch engine that gathers web-search results
from search providers. Pragna uses it for web-search capability
through a separately controlled service, keeping that path
distinct from private document retrieval.

The currently tested web-search arrangement uses result
snippets. A secure full-page fetching proxy is deferred.

## Container and system services

### Docker
Docker runs application services in containers. Pragna uses
containerized deployment for components such as Open WebUI,
PostgreSQL/pgvector, Apache Tika, and SearXNG, with controlled
network and storage configuration.

### containerd
containerd is part of the container runtime infrastructure
used by Docker. It helps manage the underlying container
execution lifecycle.

### systemd
systemd manages Linux services and their startup ordering.
Pragna uses it to control services, firstboot operations,
and recovery-related dependencies.

### Firstboot runtime modules
These are Pragna's own initialization programs rather than
a third-party product. They configure and register managed
services after installation and enforce startup prerequisites.

### RAG recovery services
Pragna's recovery helpers check registered service identities
and required dependencies before restoring managed RAG
services. Their purpose is to recover safely without blindly
trusting arbitrary containers.

## Host security and network access

### OpenSSH

The live image masks SSH service and socket activation and removes
image-time host keys. The installer generates host keys and enables
the SSH service when the user selects remote access.

### nftables host firewall

`daia-firewall.service` loads `/etc/daia-host.nft` during startup.
The dedicated `inet daia_host` table applies a default-drop policy
to incoming IPv4 and IPv6 traffic.

| Traffic | Installation policy |
|---|---|
| Loopback | Allow |
| Established and related connections | Allow |
| DHCP replies | Allow |
| ICMP and ICMPv6 | Allow |
| New SSH connections on TCP 22 | Allow when selected |
| External access to TCP 3000 | Block by default |
| New Ollama bridge connections | Require an authorized peer |
| Docker forwarding and NAT | Managed separately by Docker |

Policy reloads refresh the dedicated input chain and preserve
registered Ollama peers. The service avoids a global ruleset flush.

### Private Ollama bridge

Open WebUI communicates with host Ollama through a dedicated
bridge on the internal RAG network. The bridge verifies managed
network membership and container identity.

`daia-ollama-peer.service` registers the verified bridge interface,
Open WebUI source address and gateway address with nftables.
Its cleanup operation revokes authorization for new connections.

The relay keeps its restricted socket-family configuration.
Firewall registration runs through the separate peer service.

### Service endpoints

| Component | Intended access |
|---|---|
| Open WebUI | `http://localhost:3000` |
| Host Ollama | Loopback TCP 11434 |
| Apache Tika | `http://daia-tika:9998` internally |
| SearXNG | `http://daia-searxng:8080` internally |
| PostgreSQL and pgvector | Managed internal network |

The firewall controls host input. Container publication and Docker
forwarding require their own verification on the installed appliance.

## How the software works together

For local AI conversations, Open WebUI provides the interface
and Ollama runs the selected model.

For document questions, Apache Tika extracts text, an embedding
model converts text into vectors, and PostgreSQL with pgvector
supports similarity retrieval. The retrieved information can
then help the AI model answer the question.

For web questions, SearXNG supplies a separate search path.
Private retrieval and external web search must retain their
respective security and network boundaries.

Loom builds and installs the appliance, while Debian, KDE,
Docker, and systemd provide its operating environment.

## Declared versions and verification

The Pragna configuration declares Debian 13 on amd64 with KDE,
Open WebUI `v0.13.5-slim`, pgvector `pg17`, Apache Tika
`3.3.3.0`, a pinned SearXNG image, and an offline
nomic-embed-text artifact.

Other exact versions must be verified from their respective
package definitions or installed-system evidence.

The SearXNG integration checkpoint `cb27b8df` passed
599 selected tests across 51 suites. That is repository-level
verification, not proof of complete operation after installing
a newly built ISO on the physical laptop.

This document explains the declared application and platform
stack. It is not a complete installed-system package inventory.

## Persistence and recovery

Pragna follows a disposable-operating-system design:

- The operating system can be reinstalled or rebuilt.
- User data, models and configuration should remain recoverable.
- Backup and restore are appliance-level requirements.
- Recovery must preserve trusted service identities and data.

These are architectural requirements, not a declaration
that all recovery scenarios have passed physical testing.

## Hardware integration

Pragna targets hardware-aware operation, including:

- CPU-based inference and supported GPU acceleration.
- Wi-Fi, Ethernet and Bluetooth integration.
- Recognition of compatible removable adapters.
- Discovery of external model sources and storage devices.

Support varies by hardware and must be validated on the
target appliance.

## Implementation and validation status

### December 22, 2026 — Published source checkpoint

The desktop manifest declares 76 direct package entries.
The resulting installed package count also depends on Debian's
dependency resolution.

| Verification | Result |
|---|---:|
| Rust tests passed | 1,776 |
| Python runtime tests passed | 1,892 |
| Python build tests passed | 445 |
| Total regression tests passed | 4,113 |
| Ignored or skipped tests | 39 |
| Explicitly deferred systemd integration test | 1 |
| Separate isolated TCP packet tests passed | 17 |

The Python suites ran in separate module processes. Build testing
used the compiled artifact planner and an isolated PyYAML package.
The firewall tests used isolated network namespaces and controlled
container identity fixtures.

### December 23, 2026 — Document suite and SSH preparation

The desktop manifest declares 91 direct package entries, including
15 additional document and font packages.

The ISO workflow uses permission-aware filesystem operations to
mask SSH activation and remove generated image host keys.
The installed appliance retains its existing SSH opt-in policy.

| Verification | Result |
|---|---:|
| Registry unit tests passed | 87 |
| Engine unit tests passed | 905 |
| Combined tests passed | 992 |
| Failed tests | 0 |
| Ignored engine tests | 4 |
| Verified WhichLLM runtime files | 1,172 |

The preceding SquashFS inspection confirmed both SSH masks,
the absence of generated SSH host keys and the presence of both
installer executables. That filesystem predates the document suite.

The next ISO must verify the document packages, SSH policy and
boot metadata together.

### Physical laptop validation pending

The next Pragna installation should verify the following.

1. UEFI boot, installation and reboot.
2. Desktop login, keyboard, locale, timezone and clock synchronization.
3. Intel firmware, microcode, Wi-Fi, Bluetooth, audio and camera.
4. ZRAM activation and AppArmor enforcement.
5. Firewall startup, optional SSH and Docker network isolation.
6. Open WebUI and local Ollama inference.
7. PostgreSQL, pgvector and Apache Tika availability.
8. Nomic embedding generation, indexing and document retrieval.
9. SearXNG search and internal service connectivity.
10. Model import, benchmarking, persistence and recovery after reboot.
11. Offline document opening, editing, saving and PDF annotation.
12. Kannada and Devanagari rendering and office document compatibility.

Legacy BIOS boot requires separate validation on compatible hardware.

## Project

See the [main README](../../README.md) for Loom and
its appliance ecosystem.
