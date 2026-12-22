#![cfg_attr(windows, windows_subsystem = "windows")]

use clap::Parser;
use lan_mouse::{config::Config, service::Service};
use std::{
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
};

fn log_file(dir: &Path) -> io::Result<std::fs::File> {
    fs::create_dir_all(dir)?;
    let current = dir.join("agent.log");
    if fs::metadata(&current).is_ok_and(|m| m.len() >= 5 * 1024 * 1024) {
        let previous = dir.join("agent.previous.log");
        if previous.exists() {
            fs::remove_file(&previous)?;
        }
        fs::rename(&current, previous)?;
    }
    OpenOptions::new().create(true).append(true).open(current)
}

#[derive(Parser)]
struct AgentArgs {
    #[arg(long)]
    config: PathBuf,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = AgentArgs::parse();
    if lan_mouse_ipc::is_service_running() {
        return Ok(());
    }
    let dir = args.config.parent().expect("config directory");
    // The session supervisor can inspect the file without reading raw input.
    env_logger::Builder::from_env(
        env_logger::Env::default().filter_or("LAN_MOUSE_LOG_LEVEL", "info"),
    )
    .target(env_logger::Target::Pipe(Box::new(log_file(dir)?)))
    .init();
    let config = Config::for_agent(args.config).map_err(|error| {
        log::error!("invalid agent configuration: {error}");
        error
    })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(tokio::task::LocalSet::new().run_until(async {
        let mut service = Service::new(config).await?;
        log::info!(
            "KeyStitch agent started at commit {:?}",
            lan_mouse::config::local_commit()
        );
        service.run().await
    }));
    match result {
        Err(lan_mouse::service::ServiceError::IpcListen(
            lan_mouse_ipc::IpcListenerCreationError::AlreadyRunning,
        )) => {
            log::info!("KeyStitch agent already running");
            Ok(())
        }
        Err(error) => {
            log::error!("agent terminated: {error}");
            Err(error.into())
        }
        Ok(()) => Ok(()),
    }
}
