use anyhow::Result;
use std::path::PathBuf;

pub async fn run(config: Option<PathBuf>) -> Result<()> {
    crate::service::start(config).await
}
