use anyhow::{Context, Result, bail};

use crate::{paths, service};

pub async fn run() -> Result<()> {
    println!("Clash Verge CLI environment diagnostics");
    println!("CLI version: {}", env!("CARGO_PKG_VERSION"));
    let mut failures = 0usize;

    macro_rules! check {
        ($name:expr, $expr:expr) => {
            match $expr {
                Ok(value) => println!("[OK]   {}: {}", $name, value),
                Err(error) => {
                    failures += 1;
                    println!("[FAIL] {}: {:#}", $name, error);
                }
            }
        };
    }

    check!("UID", anyhow::Result::<_, anyhow::Error>::Ok(unsafe { libc::geteuid() }));
    check!("GID", anyhow::Result::<_, anyhow::Error>::Ok(unsafe { libc::getegid() }));
    check!("HOME", paths::home_dir().map(|p| p.display().to_string()));
    check!("XDG data directory", paths::data_home().map(|p| p.display().to_string()));
    check!("XDG state path", crate::session::state_path().map(|p| p.display().to_string()));
    check!("Clash Verge app data", paths::app_data_dir().map(|p| p.display().to_string()));
    check!("Default config", paths::default_config_path().and_then(|p| {
        anyhow::ensure!(p.is_file(), "configuration file does not exist: {}", p.display());
        std::fs::File::open(&p).with_context(|| format!("cannot read {}", p.display()))?;
        Ok(p.display().to_string())
    }));
    check!("Service core path", paths::approved_core_path().map(|p| p.display().to_string()));

    if paths::require_unprivileged_user().is_err() {
        failures += 1;
        println!("[FAIL] Execution identity: do not run with sudo");
    } else {
        println!("[OK]   Execution identity: unprivileged user");
    }

    service::configure_and_check_service(&mut failures).await;

    if failures == 0 {
        println!("Result: all checks passed");
        Ok(())
    } else {
        println!("Result: {failures} check(s) failed");
        bail!("doctor found environment or compatibility problems")
    }
}
