<div align="center">

<img src="assets/readme-banner.svg" alt="RenameXar — by RendoXar" width="100%">

**Precise, predictable batch file renaming.**

**Available** · Windows x64 · Rust · GPL-3.0-only

[Downloads](https://github.com/RendoXar/RenameXar/releases/latest) · [Source](https://github.com/RendoXar/RenameXar) · [Report an issue](https://github.com/RendoXar/RenameXar/issues) · [Xar family](https://github.com/RendoXar#02--xar-utility-family)

[English](README.md) · [Deutsch](README.de.md)

</div>

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="100%">

<a name="overview"></a>

## 01 / Overview

RenameXar is a standalone, fully portable Windows x64 utility for organizing file names. Combine rules, inspect the live preview of original and proposed names, check the selected job and explicitly confirm renaming. Files stay in their original directories; their contents are not processed.

**Published: [RenameXar 0.1.0 — Initial Release](https://github.com/RendoXar/RenameXar/releases/tag/v0.1.0).** The first functional version uses the compact SEAMLESS workspace (originally XAR DESIGN MASTER 1.0), Rust and Slint 1.17.1 with software rendering. The published interface is a product-specific reference in the approved [XAR DESIGN MASTER 1.1 — SLINT REVISION](https://github.com/RendoXar/RendoXar/blob/main/docs/XAR-SEAMLESS-UI.md); this does not imply a new native acceptance. No separate Xar application, launcher or background service is required.

<a name="planned-features"></a>
<a name="features"></a>

## 02 / Features

| Area | Capabilities |
| --- | --- |
| 📂 **Import** | Files and folders, duplicate prevention, selection and view-only filtering |
| 🔗 **Rule chains** | 13 combinable rule types; order and enable rules, recalculate from the original name |
| 🔢 **Numbering & templates** | Batch numbering, reusable filename templates and protected extensions unless explicitly edited |
| ↕️ **Order** | Natural and metadata sorting; manual target names |
| 🔎 **Live preview** | Original and proposed names side by side, with validation before execution |
| ⚙️ **Profiles** | Reusable rule profiles and a compact rule editor |
| 🛡️ **Safety & history** | Explicit confirmation, no overwrite, persistent job history and checked recovery |
| ⚡ **Lightweight UI** | Software rendering, virtualized rows and temporary isolated native file/folder/profile dialogs |
| 🌐 **Language** | German and English interface |

<a name="workflow"></a>

## 03 / Workflow

1. **Import:** add files or folders and select the entries to rename. Filtering changes the view, not the underlying selection; review the full selected job.
2. **Rules:** arrange the rule chain and inspect the live preview. Full-name templates replace the preceding base name; place prefixes and suffixes after a template if they should remain.
3. **Check job:** validate proposed names, sources, destinations and conflicts. Resolve conflicts explicitly before confirming the exact job.
4. **Rename:** start only after explicit confirmation; cancel at safe operation boundaries if necessary.
5. **History & recovery:** inspect completed jobs and explicitly confirm checked restoration where available.

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="100%">

<a name="download-and-use"></a>

## 04 / Download and use

Download the Windows x64 ZIP from [the latest release](https://github.com/RendoXar/RenameXar/releases/latest). Compare its SHA-256 checksum against `SHA256SUMS.txt`, extract it to a writable directory and run `RenameXar.exe`.

No installation or separate Rust runtime is required. Verify packages from a trusted source; a matching checksum verifies integrity, not a publisher signature.

To calculate the checksum in PowerShell:

```powershell
Get-FileHash -LiteralPath '.\YOUR-DOWNLOADED-FILE.zip' -Algorithm SHA256
```

Replace `YOUR-DOWNLOADED-FILE.zip` with the actual downloaded ZIP filename.

<a name="safety"></a>

## 05 / Safe renaming and recovery

RenameXar checks selected targets against existing directory entries, including files not imported into the job. It validates source identity, target names, permissions and native path limits before renaming. Existing files are never intentionally overwritten; no path-based overwrite fallback is used. Case-only changes, swaps and cycles use temporary names as needed.

A durable recovery journal is written before file mutations. A failure or cancellation stops the job at a safe boundary; unresolved recovery blocks new rename operations. Recovery and undo are user-controlled and revalidated, including after a restart. Ambiguous records are retained rather than guessed or silently discarded.

**Limits:** a batch is not an atomic filesystem transaction. External changes, missing permissions or damaged records can prevent restoration. Do not edit or move files concurrently. Keep backups of important files. History is not a backup of file contents; checksummed journals detect corruption, not malicious rewriting.

<a name="updates"></a>

## 06 / Updates

The optional integrated updater checks published GitHub releases. It validates the exact update asset and SHA-256 checksum, stages the update locally and requires explicit installation consent. A recovery copy is retained until startup is acknowledged. Updates are not permitted while a job or unresolved recovery is active under the product contract.

Practical live update and rollback acceptance remains pending; the owner deferred it to the next version. Do not interpret automated updater tests as confirmation of the public update path.

<a name="local-data-and-privacy"></a>

## 07 / Local data and privacy

No accounts, telemetry or cloud file processing. Application-owned persistent data is stored beside the executable:

| Path | Purpose |
| --- | --- |
| `data/settings.json` | Settings and reusable profiles |
| `data/history/` | Completed job history; default 20, selectable 20/50/100 |
| `data/recovery/` | Unresolved recovery records, never automatically evicted |

No AppData fallback, application registry entries, persistent cache or background service. Writable journal storage is required before renaming. Keep the executable and its data together; moving to another machine may affect whether file identities can be verified. Windows itself may retain OS-owned traces. Optional update checks contact GitHub.

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="100%">

<a name="technology"></a>
<a name="build-from-source"></a>

## 08 / Build from source

Requirements: Rust **1.100.1** (pinned toolchain), Windows MSVC toolchain and Visual Studio C++ Build Tools, including the Windows SDK. The committed `Cargo.lock` pins dependency resolution.

```powershell
cargo test --locked
cargo build --locked --release
```

Executable: `target/release/renamexar.exe`. The [Windows verification workflow](https://github.com/RendoXar/RenameXar/actions/workflows/windows-build.yml) runs only on deliberate build requests; publication is separate.

<a name="project-status"></a>

## 09 / Quality and acceptance

| Evidence | Verified result |
| --- | --- |
| [Practical baseline build](https://github.com/RendoXar/RenameXar/actions/runs/49928866255) | 53/53 automated tests, strict Clippy and portable package |
| [Verified release code build](https://github.com/RendoXar/RenameXar/actions/runs/49936920657) | 55/55 automated tests, strict Clippy, Rustfmt, locked software-only graph and portable package |
| Practical baseline | 12/12 and 29/29 renames and restorations; an additional 150-file rename batch reported by the owner |
| Observed baseline idle memory | Approximately 6.1 MB displayed in Windows Task Manager; not private commit, peak memory or a guaranteed requirement |

The normal-use acceptance applies to the earlier green baseline. The later UI and timestamp-handling correction passed automated checks, but the documented short native UI/icon and rename/restore smoke check remains unconfirmed. Live updater acceptance, comprehensive DPI/language/filesystem coverage and stress benchmarks are not established. The public release status does not establish those checks.

See the [product specification](docs/PRODUCT-SPECIFICATION.md) for the approved contract and the [implementation and acceptance record](docs/RENAMEXAR-0.1.0-ACCEPTANCE.md) for evidence and remaining limits.

<a name="license"></a>

## 10 / License

RenameXar is free and open-source software under the [GNU General Public License v3.0 only](LICENSE).

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="100%">

<div align="center">

**Xar utility family · by RendoXar**

**Professional Software. Unprofessional Developers.**

*Compact. Consistent. Focused.*

Standalone. Local. Focused on what matters.

<img src="https://raw.githubusercontent.com/RendoXar/RendoXar/cc385fab7f50333fc9a7cc13e6bb49c7e1f57584/assets/section-divider.svg" alt="" width="66%">

Quality Assurance by **IG Stein.**

[RENDOXAR HQ](https://rendoxar.de/) · [GitHub](https://github.com/RendoXar)

</div>
