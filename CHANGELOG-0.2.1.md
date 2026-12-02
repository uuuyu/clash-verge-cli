# 0.2.1 — merged universal Linux source

This complete source archive is based on the previous modular
`clash-verge-cli-universal-linux-0.2.0.zip`. The changes described in the
separate `universal-linux.patch` are consolidated into the source tree; no
patch application is required.

## Included behavior

- Uses the official `clash-verge-service-ipc` client and `RuntimeBundle`.
- Resolves the service-managed core directory through
  `clash_verge_service_ipc::service_paths().core_dir()`; no CLI hard-coded
  `/var/lib/clash-verge-service/cores` path.
- Honors absolute `XDG_DATA_HOME` and `XDG_STATE_HOME`, with standard HOME
  fallbacks when unset or invalid.
- Keeps CLI Session state separate from GUI and Service runtime state.
- Keeps owner token / generation checks and refuses to replace an active GUI
  or another owner's core.
- Reads the GUI-generated merged YAML and passes its contents through the
  official IPC RuntimeBundle. The CLI does not write to `/run`, `/var/lib`,
  the GUI profile directory, or the Service runtime directory.
- Retains `doctor`, `config-path`, `version`, `status`, `start`, and `stop`.

## Official IPC API cross-check

The pinned dependency is `clash-verge-service-ipc` v2.7.7. Its `src/lib.rs`
re-exports `service_paths` and `ServicePaths`; `ServicePaths::core_dir()` is
public in `src/core/paths.rs`. The API used by this source is present in the
pinned crate source.

## Verification status

The source and API references were inspected, but this environment does not
contain `rustc` or `cargo`; therefore `cargo fmt`, `cargo check`, and `cargo test`
could not be run here. This is a complete source archive, not a claim of a
successful build or runtime test. No changes were made to the GitHub repository
or to the user's Clash Verge GUI configuration.
