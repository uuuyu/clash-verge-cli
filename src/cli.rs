use anyhow::{Result, bail};
use std::{env, path::PathBuf};

use crate::{commands, config};

#[derive(Debug)]
enum Command {
    Help,
    Version,
    CliVersion,
    Status,
    Start(Option<PathBuf>),
    Stop,
    ConfigPath,
    Doctor,
}

fn usage() {
    println!(
        "clash-verge-cli {version}

Usage:
  clash-verge-cli <COMMAND> [OPTIONS]

Commands:
  version                 Show CLI, service and IPC protocol versions
  status                  Show service and Mihomo status
  start [CONFIG.yaml]     Start using the default or specified merged YAML
  start --config PATH     Start using the specified merged YAML
  stop                    Stop only the session started by this CLI
  config-path             Show the discovered Clash Verge config path
  doctor                  Diagnose paths, permissions and service compatibility
  help                    Show this help

Options:
  -h, --help              Show help
  -V, --version           Show CLI version

Run as your regular desktop user; never use sudo.",
        version = env!("CARGO_PKG_VERSION")
    );
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command> {
    let mut args = args.into_iter();
    let Some(command) = args.next() else { return Ok(Command::Help) };

    if command == "--help" || command == "-h" || command == "help" {
        return Ok(Command::Help);
    }
    if command == "--version" || command == "-V" {
        return Ok(Command::CliVersion);
    }

    let rest: Vec<String> = args.collect();
    match command.as_str() {
        "version" if rest.is_empty() => Ok(Command::Version),
        "status" if rest.is_empty() => Ok(Command::Status),
        "stop" if rest.is_empty() => Ok(Command::Stop),
        "config-path" if rest.is_empty() => Ok(Command::ConfigPath),
        "doctor" if rest.is_empty() => Ok(Command::Doctor),
        "start" => {
            let config = match rest.as_slice() {
                [] => None,
                [one] if one == "--help" || one == "-h" => return Ok(Command::Help),
                [flag, path] if flag == "--config" => Some(PathBuf::from(path)),
                [path] if !path.starts_with('-') => Some(PathBuf::from(path)),
                _ => bail!("invalid start arguments; use `start [CONFIG.yaml]` or `start --config PATH`"),
            };
            Ok(Command::Start(config))
        }
        "version" | "status" | "stop" | "config-path" | "doctor" =>
            bail!("unexpected arguments for `{command}`"),
        other => bail!("unknown command: {other}; run `clash-verge-cli help`"),
    }
}

pub async fn run() -> Result<()> {
    let command = parse_args(env::args().skip(1))?;
    match command {
        Command::Help => { usage(); Ok(()) }
        Command::Version => commands::version::run().await,
        Command::CliVersion => {
            println!("clash-verge-cli {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Status => commands::status::run().await,
        Command::Start(config) => commands::start::run(config).await,
        Command::Stop => commands::stop::run().await,
        Command::ConfigPath => config::show_config_path(),
        Command::Doctor => commands::doctor::run().await,
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, parse_args};
    use std::path::PathBuf;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn parses_existing_commands() {
        assert!(matches!(parse_args(args(&["version"])).unwrap(), Command::Version));
        assert!(matches!(parse_args(args(&["status"])).unwrap(), Command::Status));
        assert!(matches!(parse_args(args(&["stop"])).unwrap(), Command::Stop));
        assert!(matches!(parse_args(args(&["config-path"])).unwrap(), Command::ConfigPath));
        assert!(matches!(parse_args(args(&["doctor"])).unwrap(), Command::Doctor));
    }

    #[test]
    fn parses_start_with_optional_config_forms() {
        assert!(matches!(parse_args(args(&["start"])).unwrap(), Command::Start(None)));
        assert!(matches!(
            parse_args(args(&["start", "--config", "/tmp/clash.yaml"])).unwrap(),
            Command::Start(Some(path)) if path == PathBuf::from("/tmp/clash.yaml")
        ));
        assert!(matches!(
            parse_args(args(&["start", "/tmp/clash.yaml"])).unwrap(),
            Command::Start(Some(path)) if path == PathBuf::from("/tmp/clash.yaml")
        ));
    }

    #[test]
    fn rejects_extra_or_malformed_arguments() {
        assert!(parse_args(args(&["status", "extra"])).is_err());
        assert!(parse_args(args(&["start", "--config"])).is_err());
        assert!(parse_args(args(&["start", "one.yaml", "two.yaml"])).is_err());
        assert!(parse_args(args(&["stop", "--force"])).is_err());
    }
}
