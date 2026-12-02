# clash-verge-cli

A Linux command-line client for controlling the existing Clash Verge Rev
`clash-verge-service` through the official `clash-verge-service-ipc` client
crate. This is an independent community utility, not an official Clash Verge
Rev component.

Version `0.2.1` is intended to work across Linux distributions that provide a
compatible Clash Verge Rev Service. It keeps the official Service and IPC
architecture; it does not replace the Service or introduce a
distribution-specific service manager.

## Scope

This project keeps the official Clash Verge Rev Service and IPC architecture.
It does not launch Mihomo directly, replace the Service, or implement a
distribution-specific service manager.

The CLI is intended for Linux distributions where a compatible Clash Verge Rev
Service is installed. This does not mean that every distribution, libc, CPU
architecture, or Service packaging arrangement has been tested.

The CLI reads the final merged runtime YAML produced by Clash Verge Rev and
passes the runtime configuration and required assets to the official Service
through IPC. It does not independently implement the GUI's Merge rules or
execute GUI extension scripts.

## Requirements

- Clash Verge Rev installed, including its `clash-verge-service` system
  service and service-managed Mihomo core.
- Run as the regular desktop user that owns the Clash Verge Rev profile.
  **Do not run with `sudo`.**
- A Service exposing an IPC protocol compatible with the pinned client
  dependency, `clash-verge-service-ipc` tag `v2.7.7`.
- Rust 1.85 or newer (Edition 2024) and Cargo are required only when building
  from source.

The CLI uses the official IPC crate's protocol compatibility information.
Use `clash-verge-cli version` to inspect the Service build and IPC protocol
reported by the installed Service.

## Source layout

```text
src/
├── main.rs
├── cli.rs
├── paths.rs
├── config.rs
├── service.rs
├── runtime.rs
├── assets.rs
├── session.rs
└── commands/
    ├── mod.rs
    ├── start.rs
    ├── stop.rs
    ├── status.rs
    ├── version.rs
    └── doctor.rs
```

`service.rs` contains the official IPC operations; `commands/` provides the
user-facing command handlers. `assets.rs` builds the runtime resources passed
to the Service, while `paths.rs` and `session.rs` handle cross-distribution
paths and CLI-owned session state.

## Build from source

From the source archive directory, run:

```bash
cargo build --release
```

The executable is created at:

```text
target/release/clash-verge-cli
```

For a local user installation:

```bash
install -Dm755 target/release/clash-verge-cli ~/.local/bin/clash-verge-cli
```

Ensure `~/.local/bin` is included in your `PATH`.

The `0.2.1` source archive does not include `Cargo.lock`, so Cargo resolves
dependency versions when building that archive. If building from a repository
checkout that includes a lockfile, `cargo build --locked --release` can be used
to require the checked-in dependency lockfile.

To run the available Rust checks:

```bash
cargo fmt --check
cargo check
cargo test
```

A successful build or test result should only be claimed after those commands
have actually completed successfully on the target environment.

## Commands

### `version`

```bash
clash-verge-cli version
```

Displays the CLI version and queries the installed Service for its build
version and IPC protocol information.

### `status`

```bash
clash-verge-cli status
```

Displays the Service state and Mihomo runtime state, including whether a core
is active and, when available, its PID and active generation.

### `start`

Start using the default Clash Verge merged runtime YAML:

```bash
clash-verge-cli start
```

Start using an explicitly specified merged runtime YAML:

```bash
clash-verge-cli start --config /absolute/path/to/clash-verge.yaml
```

The backward-compatible positional form is also supported:

```bash
clash-verge-cli start /absolute/path/to/clash-verge.yaml
```

When no path is supplied, the CLI uses:

```text
$XDG_DATA_HOME/io.github.clash-verge-rev.clash-verge-rev/clash-verge.yaml
```

If `XDG_DATA_HOME` is unset or is not an absolute path, the default is:

```text
$HOME/.local/share/io.github.clash-verge-rev.clash-verge-rev/clash-verge.yaml
```

The application identifier used by the actual source is
`io.github.clash-verge-rev.clash-verge-rev`; therefore the complete fallback
path is:

```text
$HOME/.local/share/io.github.clash-verge-rev.clash-verge-rev/clash-verge.yaml
```

The parent directory of the selected YAML file is treated as the runtime asset
root. The selected file must exist and be readable.

`start` accepts no more than one configuration path. Extra or conflicting
arguments are rejected.

### `stop`

```bash
clash-verge-cli stop
```

Stops only the CLI-owned session whose generation and owner token were saved
when this CLI started it. It will refuse to stop a core that belongs to the
GUI or another owner.

### `config-path`

```bash
clash-verge-cli config-path
```

Displays the resolved default Clash Verge configuration path and whether the
file exists and is readable. This command is read-only.

### `doctor`

```bash
clash-verge-cli doctor
```

Runs environment and Service diagnostics. It checks:

- Effective user ID (UID) and group ID (GID).
- `HOME`, the resolved XDG data directory, and the CLI XDG state path.
- Whether the Clash Verge application data directory exists and is owned by
  the current user.
- Whether the default merged configuration file exists and can be opened.
- The Service-managed core path as resolved through the official IPC crate.
- Whether the CLI is running as an unprivileged user rather than root.
- Whether the Service can be reached through IPC.
- The Service build and IPC protocol compatibility.
- Service state, Mihomo active state, core PID, and active generation when
  available.

`doctor` is diagnostic only. It does not start or stop Mihomo, rewrite YAML,
change profiles or subscriptions, or modify Service configuration. It resolves
the intended CLI state path without creating the session directory.

### Help and version options

```bash
clash-verge-cli help
clash-verge-cli --help
clash-verge-cli -h
clash-verge-cli --version
clash-verge-cli -V
```

`--version` and `-V` print only the CLI version. The `help`, `--help`, and
`-h` forms print the general usage information. `start --help` and
`start -h` also print that general usage information; they do not provide a
separate command-specific help page.

Running the CLI without a command also prints the general usage information.

## Cross-distribution path handling

- The Clash Verge application data directory is resolved using
  `XDG_DATA_HOME`. If it is unset or not an absolute path, the CLI falls back
  to `$HOME/.local/share`.
- The Clash Verge application identifier is
  `io.github.clash-verge-rev.clash-verge-rev`.
- CLI session state is resolved using `XDG_STATE_HOME`. If it is unset or not
  an absolute path, the CLI falls back to `$HOME/.local/state`.
- The Service-managed core directory is resolved through the official IPC
  crate's `service_paths().core_dir()` API and the core name
  `verge-mihomo`, rather than by hard-coding a distribution-specific
  `/var/lib/...` path.
- The CLI does not invoke a package manager, `systemd` command, or
  distribution-specific installer command.

The XDG variables are accepted only when their values are absolute paths.
Relative or unset values use the corresponding `$HOME/.local/...` fallback.

## Runtime assets

When preparing the request for the official Service, the CLI collects runtime
assets referenced by the merged YAML, including:

- Applicable local and HTTP-based proxy-provider and rule-provider files.
- Referenced SSH private-key files used by SSH proxies, including SSH entries
  in proxy-provider payloads.
- Recognized GEO data files, including `Country.mmdb`, `ASN.mmdb`,
  `geoip.dat`, `geosite.dat`, `geoip.metadb`, and `GeoSite.dat`.

Local provider files and referenced local SSH key files are resolved relative
to the configuration directory (or from an absolute path) and must remain
within that directory to be collected. Runtime asset destinations are checked
to prevent paths from escaping the configuration directory. Missing local
provider files are left for Mihomo to report, matching the collector behavior.

The CLI passes the resulting runtime bundle to the official Service. The
privileged Service remains responsible for authoritative validation of the
service-managed core executable path.

## Behavior and safety

- The CLI does not launch Mihomo directly. It asks `clash-verge-service` to
  manage the service-owned core through the official IPC interface.
- `start` checks IPC protocol compatibility and refuses to replace an
  already-active Service core, including a GUI-owned core. Stop the GUI-owned
  core first before starting a CLI-owned session.
- `stop` verifies that the active generation matches the generation saved by
  this CLI and supplies the saved owner session token. It refuses to stop a
  session belonging to another owner.
- The CLI generates a random session token for its start request. The saved
  session data is stored below
  `$XDG_STATE_HOME/clash-verge-cli/session.json` (or the XDG fallback).
- The CLI state directory is restricted to mode `0700`, and the session file
  to mode `0600`.
- If Mihomo starts successfully but saving the CLI session state fails, the
  CLI attempts to roll back the newly started session using the generation and
  owner token. A rollback failure is reported rather than hidden.
- The CLI reads the final merged runtime YAML generated by Clash Verge Rev; it
  does not independently interpret GUI Merge rules or run GUI extension
  scripts.
- It does not edit profiles, subscription files, GUI settings, or Service
  configuration files.
- `config-path` is read-only, and `doctor` is diagnostic only.

## Troubleshooting

If `version`, `status`, `start`, or `doctor` reports a Service connection or
protocol error:

1. Confirm that Clash Verge Rev and its `clash-verge-service` are installed
   and running.
2. Run the CLI as the regular desktop user who owns the Clash Verge profile;
   do not use `sudo`.
3. Run:

   ```bash
   clash-verge-cli version
   clash-verge-cli doctor
   ```

4. Check that the installed Service exposes an IPC protocol compatible with
   the CLI's pinned `clash-verge-service-ipc` v2.7.7 dependency.

If `start` reports that a core is already active, it will not replace that
core. Check the GUI/Service state and stop the existing GUI-owned core through
the appropriate GUI workflow before retrying. Do not use the CLI's `stop`
command to stop a session that this CLI did not start.

## Verification status

The `0.2.1` source archive includes the complete modular source tree and the
changes consolidated from the preceding modular source/patch. The source and
the referenced IPC API were inspected. However, the Rust toolchain was not
available in the environment used for that source review, so `cargo fmt`,
`cargo check`, `cargo test`, and a successful runtime test were not completed
there. This README does not claim that the archive has been successfully
compiled or runtime-tested.

## License

GPL-3.0-only. See [LICENSE](LICENSE).
