use anyhow::Result;

pub async fn run() -> Result<()> {
    crate::service::version().await
}
