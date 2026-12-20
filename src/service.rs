use anyhow::{Context, Result, bail, ensure};
use clash_verge_service_ipc::{OwnerSessionProof, StartClashRequest};
use std::{path::PathBuf, time::Duration};

use crate::{paths, runtime, session::{self, SavedSession}};

pub async fn configure_ipc() {
    clash_verge_service_ipc::set_config(Some(clash_verge_service_ipc::IpcConfig {
        default_timeout: Duration::from_secs(3),
        max_retries: 10,
        retry_delay: Duration::from_millis(200),
    })).await;
}

pub async fn version() -> Result<()> {
    configure_ipc().await;
    let r = clash_verge_service_ipc::get_version().await?;
    ensure!(r.code == 0, "service returned {}: {}", r.code, r.message);
    let info = r.data.context("service omitted protocol information")?;
    println!("CLI version: {}", env!("CARGO_PKG_VERSION"));
    println!("Service build: {}", info.build_version);
    println!("Protocol: {}.{}", info.protocol.epoch, info.protocol.revision);
    println!("Minimum client revision: {}", info.min_client_revision);
    Ok(())
}

pub async fn status() -> Result<()> {
    paths::require_unprivileged_user()?;
    configure_ipc().await;
    let cred = paths::credentials()?;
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

pub async fn start(config_arg: Option<PathBuf>) -> Result<()> {
    paths::require_unprivileged_user()?;
    configure_ipc().await;

    let cred = paths::credentials()?;
    let info = clash_verge_service_ipc::get_version().await?;
    ensure!(info.code == 0, "cannot query service protocol: {} ({})", info.message, info.code);
    let protocol = info.data.context("service omitted protocol data")?;
    ensure!(
        protocol.protocol.epoch == clash_verge_service_ipc::PROTOCOL_EPOCH
            && protocol.protocol.revision >= clash_verge_service_ipc::MIN_REQUIRED_SERVICE_REVISION,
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

    let config_file = match config_arg {
        Some(path) => path,
        None => paths::default_config_path()?,
    };
    ensure!(config_file.is_file(), "runtime config not found: {}", config_file.display());
    // Resolve the service-approved core directory from the official IPC crate.
    // The privileged service still performs the authoritative executable validation.
    let core = paths::approved_core_path()?;
    let runtime = runtime::collect_runtime_bundle(&config_file, &core)?;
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
    if let Err(save_error) = session::save_session(&SavedSession { generation, token: token.clone() }) {
        let proof = OwnerSessionProof { generation, token };
        let stop_result = clash_verge_service_ipc::stop_clash(&cred, &proof)
            .await
            .map(|response| (response.code, response.message))
            .map_err(anyhow::Error::from);
        return Err(session_save_rollback_error(save_error, stop_result));
    }

    println!("Mihomo started through clash-verge-service.");
    println!("Core PID: available via `clash-verge-cli status`");
    println!("Session generation: {}", generation);
    println!("Use `clash-verge-cli stop` to stop this CLI-owned session.");
    Ok(())
}

pub async fn stop() -> Result<()> {
    paths::require_unprivileged_user()?;
    configure_ipc().await;
    let cred = paths::credentials()?;
    let saved = session::load_session()?;

    let status = clash_verge_service_ipc::get_status(&cred).await?;
    ensure!(status.code == 0, "cannot query service status: {} ({})", status.message, status.code);
    let status = status.data.context("service omitted status data")?;
    ensure!(
        active_generation_matches(status.is_active, status.active_generation, saved.generation),
        "the active service generation does not match this CLI's saved session; refusing to stop another owner's core"
    );

    let proof = OwnerSessionProof { generation: saved.generation, token: saved.token };
    let response = clash_verge_service_ipc::stop_clash(&cred, &proof).await?;
    ensure!(response.code == 0, "service refused to stop Mihomo ({}): {}", response.code, response.message);
    session::remove_session()?;
    println!("CLI-owned Mihomo session stopped through clash-verge-service.");
    Ok(())
}

fn active_generation_matches(is_active: bool, active_generation: Option<u64>, saved_generation: u64) -> bool {
    is_active && active_generation == Some(saved_generation)
}

fn session_save_rollback_error(
    save_error: anyhow::Error,
    stop_result: Result<(u16, String)>,
) -> anyhow::Error {
    match stop_result {
        Ok((0, _)) => anyhow::anyhow!(
            "Mihomo was started, but saving the CLI session failed; the newly started core was rolled back. Session-save error: {save_error}"
        ),
        Ok((code, message)) => anyhow::anyhow!(
            "Mihomo was started, but saving the CLI session failed and rollback was refused ({}): {}. Session-save error: {save_error}",
            code, message
        ),
        Err(stop_error) => anyhow::anyhow!(
            "Mihomo was started, but saving the CLI session failed and rollback IPC failed: {stop_error}. Session-save error: {save_error}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{active_generation_matches, session_save_rollback_error};

    #[test]
    fn generation_mismatch_refuses_local_stop_precheck() {
        assert!(!active_generation_matches(true, Some(9), 10));
        assert!(!active_generation_matches(false, Some(10), 10));
        assert!(!active_generation_matches(true, None, 10));
        assert!(active_generation_matches(true, Some(10), 10));
    }

    #[test]
    fn reports_rollback_outcome_after_session_save_failure() {
        let rolled_back = session_save_rollback_error(
            anyhow::anyhow!("disk full"),
            Ok((0, "ok".into())),
        );
        assert!(rolled_back.to_string().contains("newly started core was rolled back"));
        assert!(rolled_back.to_string().contains("disk full"));

        let refused = session_save_rollback_error(
            anyhow::anyhow!("disk full"),
            Ok((403, "stale proof".into())),
        );
        assert!(refused.to_string().contains("rollback was refused (403)"));

        let unavailable = session_save_rollback_error(anyhow::anyhow!("disk full"), Err(anyhow::anyhow!("offline")));
        assert!(unavailable.to_string().contains("rollback IPC failed: offline"));
    }
}


pub async fn configure_and_check_service(failures: &mut usize) {
    configure_ipc().await;
    match clash_verge_service_ipc::get_version().await {
        Ok(response) if response.code == 0 => {
            if let Some(info) = response.data {
                println!("[OK]   Service: build {}", info.build_version);
                println!("[OK]   IPC protocol: {}.{}", info.protocol.epoch, info.protocol.revision);
                if info.protocol.epoch == clash_verge_service_ipc::PROTOCOL_EPOCH
                    && info.protocol.revision >= clash_verge_service_ipc::MIN_REQUIRED_SERVICE_REVISION
                {
                    println!("[OK]   IPC compatibility: compatible");
                } else {
                    *failures += 1;
                    println!("[FAIL] IPC compatibility: incompatible with this CLI");
                }
            } else {
                *failures += 1;
                println!("[FAIL] Service: response omitted version information");
            }
        }
        Ok(response) => {
            *failures += 1;
            println!("[FAIL] Service version: {} ({})", response.message, response.code);
        }
        Err(error) => {
            *failures += 1;
            println!("[FAIL] Service connection: {error:#}");
        }
    }

    match paths::credentials() {
        Ok(credentials) => match clash_verge_service_ipc::get_status(&credentials).await {
            Ok(response) if response.code == 0 => {
                if let Some(status) = response.data {
                    println!("[OK]   Service state: {:?}", status.service_state);
                    println!("[OK]   Mihomo active: {}", status.is_active);
                    println!("[OK]   Core PID: {}", status.core_pid.map(|v| v.to_string()).unwrap_or_else(|| "none".into()));
                    println!("[OK]   Active generation: {}", status.active_generation.map(|v| v.to_string()).unwrap_or_else(|| "none".into()));
                } else {
                    *failures += 1;
                    println!("[FAIL] Service status: response omitted status data");
                }
            }
            Ok(response) => {
                *failures += 1;
                println!("[FAIL] Service status: {} ({})", response.message, response.code);
            }
            Err(error) => {
                *failures += 1;
                println!("[FAIL] Service status IPC: {error:#}");
            }
        },
        Err(error) => {
            *failures += 1;
            println!("[FAIL] Service credentials: {error:#}");
        }
    }
}
