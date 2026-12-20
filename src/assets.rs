use anyhow::{Context, Result, bail, ensure};
use clash_verge_service_ipc::{RemoteProvider, RuntimeAsset, RuntimeBundle};
use serde_yaml_ng::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
};

const GEO_ASSETS: &[&str] = &[
    "Country.mmdb", "ASN.mmdb", "geoip.dat", "geosite.dat", "geoip.metadb", "GeoSite.dat",
];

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
        // Missing local provider files remain for Mihomo to report, as in the GUI collector.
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
    if let Some(seq) = config.as_mapping_mut()
        .and_then(|m| m.get_mut("proxies"))
        .and_then(Value::as_sequence_mut)
    {
        collect_ssh_list(seq, root, assets, destinations)?;
    }
    if let Some(providers) = config.as_mapping_mut()
        .and_then(|m| m.get_mut("proxy-providers"))
        .and_then(Value::as_mapping_mut)
    {
        for provider in providers.values_mut() {
            if let Some(seq) = provider.get_mut("payload").and_then(Value::as_sequence_mut) {
                collect_ssh_list(seq, root, assets, destinations)?;
            }
        }
    }
    Ok(())
}

pub fn collect_runtime_bundle(config_file: &Path, core_path: &Path) -> Result<RuntimeBundle> {
    let canonical_config = fs::canonicalize(config_file)
        .with_context(|| format!("cannot resolve runtime config: {}", config_file.display()))?;
    let root = canonical_config
        .parent()
        .context("resolved config file has no parent")?
        .to_path_buf();
    let yaml = fs::read_to_string(&canonical_config)
        .with_context(|| format!("cannot read runtime config: {}", canonical_config.display()))?;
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

