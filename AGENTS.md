# RenameXar — current developer entry

Read [shared RendoXar agent rules](https://github.com/RendoXar/RendoXar/blob/main/AGENTS.md), then this file.

## Baseline (15 December 2026)
Planning only; no current application code, executable or release. Earlier experimental Python script retired from current branch; Git retains its history. Rust and Windows are intended, GUI library/architecture/packaging/license still undecided. [README](README.md) is the existing planning overview, not an implementation claim.

## Scope of future work
Compact standalone batch renaming, configurable rules, numbering, ordering, old/new preview, conflict prevention and recoverability; German/English, local operation, no accounts or telemetry.
Before implementation, agree on actual task workflow, exact features and safety transitions (collisions, partial failure, cancellation, recovery, case-only renames and filename validity as applicable). Treat these as design questions, not implemented guarantees. Use shared SEAMLESS UI and function-design method; do not clone ImageXar menus or a common engine.
Do not start implementation or publish until the product task is agreed. No artificial release schedule. Update English/German README together when status changes.
