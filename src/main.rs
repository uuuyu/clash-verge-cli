mod assets;
mod cli;
mod commands;
mod config;
mod paths;
mod runtime;
mod service;
mod session;

#[tokio::main]
async fn main() {
    if let Err(error) = cli::run().await {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
}
