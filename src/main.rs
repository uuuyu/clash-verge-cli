use anyhow::{Context, Result, bail, ensure};
use clash_verge_service_ipc::{
    OwnerCredentials, OwnerIdentity, OwnerSessionProof, RemoteProvider, RuntimeAsset,
    RuntimeBundle, StartClashRequest,
};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::{Mapping, Value};
use std::{
    collections::{HashMap, HashSet},
    env,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    time::Duration,
};

const APP_ID: &str = "io.github.clash-verge-rev.clash-verge-rev";
const CORE_PATH: &str = "/var/lib/clash-verge-service/cores/verge-mihomo";
const GEO_ASSETS: &[&str] = &[
    "Country.mmdb", "ASN.mmdb", "geoip.dat", "geosite.dat", "geoip.metadb", "GeoSite.dat",
];

#[derive(Debug, Serialize, Deserialize)]
struct SavedSession {
    generation: u64,
    token: String,
}

fn home_dir() -> Result<PathBuf> {
    let home = env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home))
}

fn app_data_dir() -> Result<PathBuf> {
    let path = home_dir()?.join(".local/share").join(APP_ID);
    let canonical = fs::canonicalize(&path)
        .with_context(|| format!("application data directory does not exist: {}", path.display()))?;
    let meta = fs::metadata(&canonical)?;
    let uid = unsafe { libc::geteuid() };
    ensure!(meta.uid() == uid, "application data directory is not owned by the current user");
    Ok(canonical)
}

fn credentials() -> Result<OwnerCredentials> {
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    Ok(OwnerCredentials {
        identity: OwnerIdentity::Unix { uid, gid },
        app_data_dir: app_data_dir()?.to_string_lossy().into_owned(),
        token: None,
    })
}

fn state_dir() -> Result<PathBuf> {
    let path = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or(home_dir()?.join(".local/state"))
        .join("clash-verge-cli");
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

fn session_file() -> Result<PathBuf> {
    Ok(state_dir()?.join("session.json"))
}

fn save_session(session: &SavedSession) -> Result<()> {
    let path = session_file()?;
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(session)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, &path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

fn load_session() -> Result<SavedSession> {
    let path = session_file()?;
    let bytes = fs::read(&path)
        .with_context(|| format!("no CLI-owned session file at {}; start with this CLI first", path.display()))?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn remove_session() -> Result<()> {
    let path = session_file()?;
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn require_unprivileged_user() -> Result<()> {
    ensure!(unsafe { libc::geteuid() } != 0, "do not run this CLI with sudo; run it as your desktop user");
    Ok(())
}

async fn configure_ipc() {
    clash_verge_service_ipc::set_config(Some(clash_verge_service_ipc::IpcConfig {
        default_timeout: Duration::from_secs(3),
        max_retries: 10,
        retry_delay: Duration::from_millis(200),
    })).await;
}

fn relative_destination(path: &Path) -> Result<String> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => bail!("runtime asset path escapes the config directory: {}", path.display()),
        }
    }
    ensure!(!out.as_os_str().is_empty(), "empty runtime asset destination");
    Ok(out.to_string_lossy().replace('\\', "/"))
}

fn local_source(root: &Path, raw: &str) -> Result<PathBuf> {
    let p = Path::new(raw);
    let joined = if p.is_absolute() { p.to_path_buf() } else { root.join(p) };
    let canonical = fs::canonicalize(&joined)
        .with_context(|| format!("local provider file is missing: {}", joined.display()))?;
    ensure!(canonical.starts_with(root), "local provider is outside the config directory: {}", canonical.display());
    Ok(canonical)
}

fn canonicalize_with_missing_tail(path: &Path) -> Result<PathBuf> {
    let mut ancestor = path;
    let mut tail = Vec::new();
    while !ancestor.exists() {
        tail.push(ancestor.file_name().context("provider path has no existing ancestor")?.to_os_string());
        ancestor = ancestor.parent().context("provider path has no parent")?;
    }
    let mut result = fs::canonicalize(ancestor)?;
    for part in tail.iter().rev() {
        result.push(part);
    }
    Ok(result)
}

fn provider_destination(root: &Path, raw: &str) -> Result<String> {
    let p = Path::new(raw);
    ensure!(
        !p.components().any(|c| matches!(c, Component::ParentDir)),
        "provider destination contains '..': {raw}"
    );
    if p.is_absolute() {
        let normalized = canonicalize_with_missing_tail(p)?;
        let rel = normalized.strip_prefix(root)
            .with_context(|| format!("absolute provider destination is outside config directory: {raw}"))?;
        relative_destination(rel)
    } else {
        relative_destination(p)
    }
}

fn collect_provider_section(
    config: &mut Value,
    section: &str,
    root: &Path,
    assets: &mut Vec<RuntimeAsset>,
    remote: &mut Vec<RemoteProvider>,
    destinations: &mut HashSet<String>,
    remote_urls: &mut HashMap<String, String>,
) -> Result<()> {
    let Some(providers) = config.as_mapping_mut()
        .and_then(|m| m.get_mut(Value::String(section.to_owned())))
        .and_then(Value::as_mapping_mut) else {
        return Ok(());
    };

    for (_name, provider_value) in providers.iter_mut() {
        let Some(provider) = provider_value.as_mapping_mut() else { continue };
        let Some(raw_path) = provider.get(Value::String("path".into())).and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        let is_http = provider.get(Value::String("type".into())).and_then(Value::as_str) == Some("http");
        if is_http {
            let Some(url) = provider.get(Value::String("url".into())).and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            let destination = provider_destination(root, &raw_path)?;
            if let Some(previous) = remote_urls.get(&destination) {
                ensure!(previous == &url, "two remote providers use the same destination for different URLs: {destination}");
            } else {
                ensure!(destinations.insert(destination.clone()), "runtime destination is claimed more than once: {destination}");
                remote_urls.insert(destination.clone(), url.clone());
                remote.push(RemoteProvider { destination: destination.clone(), url });
            }
            provider.insert(Value::String("path".into()), Value::String(destination));
        } else if let Ok(source) = local_source(root, &raw_path) {
            let rel = source.strip_prefix(root)?;
            let destination = relative_destination(rel)?;
            if destinations.insert(destination.clone()) {
                assets.push(RuntimeAsset {
                    source: source.to_string_lossy().into_owned(),
                    destination: destination.clone(),
                });
            }
            provider.insert(Value::String("path".into()), Value::String(destination));
        }
        // As in the official collector, an unavailable local provider is left for Mihomo to report.
    }
    Ok(())
}


fn collect_ssh_list(
    seq: &mut Vec<Value>,
    root: &Path,
    assets: &mut Vec<RuntimeAsset>,
    destinations: &mut HashSet<String>,
) -> Result<()> {
    for proxy in seq.iter_mut().filter_map(Value::as_mapping_mut) {
        if proxy.get("type").and_then(Value::as_str) != Some("ssh") {
            continue;
        }
        let Some(raw) = proxy.get("private-key").and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        if raw.is_empty() || raw.contains("PRIVATE KEY") {
            continue;
        }
        if let Ok(source) = local_source(root, &raw) {
            let mut n = 0usize;
            let destination = loop {
                let candidate = format!("ssh-private-key-{n}");
                if destinations.insert(candidate.clone()) {
                    break candidate;
                }
                n += 1;
            };
            assets.push(RuntimeAsset {
                source: source.to_string_lossy().into_owned(),
                destination: destination.clone(),
            });
            proxy.insert(Value::String("private-key".into()), Value::String(destination));
        }
    }
    Ok(())
}

fn collect_ssh_keys(
    config: &mut Value,
    root: &Path,
    assets: &mut Vec<RuntimeAsset>,
    destinations: &mut HashSet<String>,
) -> Result<()> {
    if let Some(seq) = config
        .as_mapping_mut()
        .and_then(|m| m.get_mut("proxies"))
        .and_then(Value::as_sequence_mut)
    {
        collect_ssh_list(seq, root, assets, destinations)?;
    }

    if let Some(providers) = config
        .as_mapping_mut()
        .and_then(|m| m.get_mut("proxy-providers"))
        .and_then(Value::as_mapping_mut)
    {
        for provider in providers.values_mut() {
            if let Some(seq) = provider
                .get_mut("payload")
                .and_then(Value::as_sequence_mut)
            {
                collect_ssh_list(seq, root, assets, destinations)?;
            }
        }
    }
    Ok(())
}

fn collect_runtime_bundle(config_file: &Path, core_path: &Path) -> Result<RuntimeBundle> {
    let root = fs::canonicalize(config_file.parent().context("config file has no parent")?)?;
    let yaml = fs::read_to_string(config_file)
        .with_context(|| format!("cannot read runtime config: {}", config_file.display()))?;
    let mut config: Value = serde_yaml_ng::from_str(&yaml)
        .with_context(|| format!("cannot parse runtime config: {}", config_file.display()))?;

    let mut assets = Vec::new();
    let mut remote = Vec::new();
    let mut destinations = HashSet::new();
    let mut remote_urls = HashMap::new();

    collect_provider_section(&mut config, "proxy-providers", &root, &mut assets, &mut remote, &mut destinations, &mut remote_urls)?;
    collect_provider_section(&mut config, "rule-providers", &root, &mut assets, &mut remote, &mut destinations, &mut remote_urls)?;
    collect_ssh_keys(&mut config, &root, &mut assets, &mut destinations)?;

    for filename in GEO_ASSETS {
        let source = root.join(filename);
        if source.is_file() && destinations.insert((*filename).to_owned()) {
            assets.push(RuntimeAsset {
                source: fs::canonicalize(&source)?.to_string_lossy().into_owned(),
                destination: (*filename).to_owned(),
            });
        }
    }

    Ok(RuntimeBundle {
        yaml: serde_yaml_ng::to_string(&config)?,
        assets,
        remote_providers: remote,
        core_path: core_path.to_string_lossy().into_owned(),
    })
}

async fn version() -> Result<()> {
    configure_ipc().await;
    let r = clash_verge_service_ipc::get_version().await?;
    ensure!(r.code == 0, "service returned {}: {}", r.code, r.message);
    let info = r.data.context("service omitted protocol information")?;
    println!("Service build: {}", info.build_version);
    println!("Protocol: {}.{}", info.protocol.epoch, info.protocol.revision);
    println!("Minimum client revision: {}", info.min_client_revision);
    Ok(())
}

async fn status() -> Result<()> {
    require_unprivileged_user()?;
    configure_ipc().await;
    let cred = credentials()?;
    let r = clash_verge_service_ipc::get_status(&cred).await?;
    ensure!(r.code == 0, "service returned {}: {}", r.code, r.message);
    let s = r.data.context("service omitted status data")?;
    println!("Active: {}", s.is_active);
    println!("Service state: {:?}", s.service_state);
    println!("Core PID: {}", s.core_pid.map(|v| v.to_string()).unwrap_or_else(|| "none".into()));
    println!("Active generation: {}", s.active_generation.map(|v| v.to_string()).unwrap_or_else(|| "none".into()));
    println!("Desired core running: {}", s.desired_core_should_be_running);
    Ok(())
}

async fn start(config_arg: Option<String>) -> Result<()> {
    require_unprivileged_user()?;
    configure_ipc().await;

    let cred = credentials()?;
    let info = clash_verge_service_ipc::get_version().await?;
    ensure!(info.code == 0, "cannot query service protocol: {} ({})", info.message, info.code);
    let protocol = info.data.context("service omitted protocol data")?;
    ensure!(
        protocol.protocol.epoch == 2 && protocol.protocol.revision >= 5,
        "incompatible service protocol: {}.{}",
        protocol.protocol.epoch,
        protocol.protocol.revision
    );

    let status = clash_verge_service_ipc::get_status(&cred).await?;
    ensure!(status.code == 0, "cannot query service status: {} ({})", status.message, status.code);
    let status = status.data.context("service omitted status data")?;
    if status.is_active {
        bail!(
            "service already has an active core (PID {:?}, generation {:?}); refusing to replace it. Stop the GUI-owned core first, then retry",
            status.core_pid,
            status.active_generation
        );
    }

    let app = app_data_dir()?;
    let config_file = config_arg.map(PathBuf::from).unwrap_or_else(|| app.join("clash-verge.yaml"));
    ensure!(config_file.is_file(), "runtime config not found: {}", config_file.display());
    // Do not inspect the service-managed core from the unprivileged client:
    // /var/lib/clash-verge-service may not be traversable by this UID.
    // The privileged service is responsible for validating the core path.
    let core = Path::new(CORE_PATH);
    let runtime = collect_runtime_bundle(&config_file, core)?;
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).context("cannot generate session token")?;
    let token: String = random.iter().map(|b| format!("{b:02x}")).collect();

    let request = StartClashRequest {
        runtime,
        proposed_session_token: token.clone(),
        macos_proxy: None,
    };
    let response = clash_verge_service_ipc::start_clash(&cred, &request).await?;
    ensure!(response.code == 0, "service refused to start Mihomo ({}): {}", response.code, response.message);
    let result = response.data.context("service returned success without session data")?;
    let generation = result.session.generation;
    if let Err(save_error) = save_session(&SavedSession { generation, token: token.clone() }) {
        // The service may already have started the core. Roll it back with the
        // exact owner proof returned by this start request to avoid an orphan.
        let proof = OwnerSessionProof { generation, token };
        match clash_verge_service_ipc::stop_clash(&cred, &proof).await {
            Ok(stop_response) if stop_response.code == 0 => {
                bail!("Mihomo was started, but saving the CLI session failed; the newly started core was rolled back. Session-save error: {}", save_error);
            }
            Ok(stop_response) => {
                bail!("Mihomo was started, but saving the CLI session failed and rollback was refused ({}): {}. Session-save error: {}", stop_response.code, stop_response.message, save_error);
            }
            Err(stop_error) => {
                bail!("Mihomo was started, but saving the CLI session failed and rollback IPC failed: {}. Session-save error: {}", stop_error, save_error);
            }
        }
    }

    println!("Mihomo started through clash-verge-service.");
    println!("Core PID: available via `clash-verge-cli status`");
    println!("Session generation: {}", generation);
    println!("Use `clash-verge-cli stop` to stop this CLI-owned session.");
    Ok(())
}

async fn stop() -> Result<()> {
    require_unprivileged_user()?;
    configure_ipc().await;
    let cred = credentials()?;
    let saved = load_session()?;

    let status = clash_verge_service_ipc::get_status(&cred).await?;
    ensure!(status.code == 0, "cannot query service status: {} ({})", status.message, status.code);
    let status = status.data.context("service omitted status data")?;
    ensure!(
        status.is_active && status.active_generation == Some(saved.generation),
        "the active service generation does not match this CLI's saved session; refusing to stop another owner's core"
    );

    let proof = OwnerSessionProof { generation: saved.generation, token: saved.token };
    let response = clash_verge_service_ipc::stop_clash(&cred, &proof).await?;
    ensure!(response.code == 0, "service refused to stop Mihomo ({}): {}", response.code, response.message);
    remove_session()?;
    println!("CLI-owned Mihomo session stopped through clash-verge-service.");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "help".into());
    let result = match command.as_str() {
        "version" => version().await,
        "status" => status().await,
        "start" => start(args.next()).await,
        "stop" => stop().await,
        "help" | "--help" | "-h" => {
            println!("clash-verge-cli {}\n\nCommands:\n  version             Show service IPC version\n  status              Show service/core status\n  start [CONFIG.yaml] Start the approved service core via IPC\n  stop                Stop only the session started by this CLI\n\nRun as your normal desktop user, never with sudo.", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => bail!("unknown command: {other}; run `clash-verge-cli help`"),
    };
    if let Err(error) = result {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
    Ok(())
}
