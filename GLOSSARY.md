# Glossary: T3 Code term -> Ochre name

Meanings follow docs/internals/00_glossary.md.

| T3 term | Meaning | Rust |
| --- | --- | --- |
| Project | Workspace record rooted at a directory | `ochre_core::Project`, `ProjectId` |
| Thread | Durable conversation for a project | `ochre_core::Thread`, `ThreadId` |
| Turn / run | One user-to-agent cycle | `ochre_core::Turn`, `TurnId`, `TurnStatus` |
| Message / item | A user or assistant entry, tool call | `ochre_core::Item`, `ItemKind` |
| Command | Request to change state | `ochre_core::Command` |
| Event | Persisted fact | `ochre_core::Event` |
| Orchestrator | Serializes commands, decides events, no I/O | `ochre_core::decide` |
| Projection | Persisted current state | `ochre_core::State` (in memory), `projections` table |
| Outbox effect | Side-effect intent committed with events | `ochre_core::Effect` |
| Effect worker | Runs effects after commit | `ochre_engine::worker` |
| Provider | Agent runtime (Claude Code, Codex) | `ochre_core::ProviderKind` |
| Adapter | Native protocol <-> Ochre events | `ochre_engine::provider::ProviderAdapter` |
| Session | Provider runtime attached to a thread | `ochre_engine::provider::Session` |
| Runtime mode | Permission policy | `ochre_core::PermissionMode` |
| Pending request | Approval/question the agent waits on | `ochre_core::Request`, `RequestId` |
| Checkpoint | Workspace snapshot as hidden git ref | `ochre_engine::git::Checkpoint` (W2.1) |
| T3 home | Base data dir | `ochre_engine::paths::home()` (`OCHRE_HOME`) |
