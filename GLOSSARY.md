# Glossary: T3 Code term -> Hermit name

Meanings follow docs/internals/00_glossary.md.

| T3 term | Meaning | Rust |
| --- | --- | --- |
| Project | Workspace record rooted at a directory | `hermit_core::Project`, `ProjectId` |
| Thread | Durable conversation for a project | `hermit_core::Thread`, `ThreadId` |
| Turn / run | One user-to-agent cycle | `hermit_core::Turn`, `TurnId`, `TurnStatus` |
| Message / item | A user or assistant entry, tool call | `hermit_core::Item`, `ItemKind` |
| Command | Request to change state | `hermit_core::Command` |
| Event | Persisted fact | `hermit_core::Event` |
| Orchestrator | Serializes commands, decides events, no I/O | `hermit_core::decide` |
| Projection | Persisted current state | `hermit_core::State` (in memory), `projections` table |
| Outbox effect | Side-effect intent committed with events | `hermit_core::Effect` |
| Effect worker | Runs effects after commit | `hermit_engine::worker` |
| Provider | Agent runtime (Claude Code, Codex) | `hermit_core::ProviderKind` |
| Adapter | Native protocol <-> Hermit events | `hermit_engine::provider::ProviderAdapter` |
| Session | Provider runtime attached to a thread | `hermit_engine::provider::Session` |
| Runtime mode | Permission policy | `hermit_core::PermissionMode` |
| Pending request | Approval/question the agent waits on | `hermit_core::Request`, `RequestId` |
| Checkpoint | Workspace snapshot as hidden git ref | `hermit_engine::git::Checkpoint` (W2.1) |
| T3 home | Base data dir | `hermit_engine::paths::home()` (`HERMIT_HOME`) |
