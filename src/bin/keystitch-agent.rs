#![cfg_attr(windows, windows_subsystem = "windows")]

use clap::Parser;
use lan_mouse::{config::Config, service::Service};
use std::{
    env,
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
    config: Option<PathBuf>,
    #[cfg(target_os = "macos")]
    #[arg(long)]
    request_permissions: bool,
    #[cfg(target_os = "macos")]
    #[arg(long)]
    check_permissions: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = AgentArgs::parse();
    #[cfg(target_os = "macos")]
    if args.request_permissions || args.check_permissions {
        if !mac_permissions::check(args.request_permissions) {
            std::process::exit(2);
        }
        return Ok(());
    }
    let config_path = match args.config {
        Some(path) => path,
        None => default_config()?,
    };
    if lan_mouse_ipc::is_service_running() {
        return Ok(());
    }
    let dir = config_path.parent().expect("config directory");
    // The session supervisor can inspect the file without reading raw input.
    env_logger::Builder::from_env(
        env_logger::Env::default().filter_or("LAN_MOUSE_LOG_LEVEL", "info"),
    )
    .target(env_logger::Target::Pipe(Box::new(log_file(dir)?)))
    .init();
    let config = Config::for_agent(config_path).map_err(|error| {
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

fn default_config() -> io::Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let path = env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support/KeyStitch"));
    #[cfg(windows)]
    let path = env::var_os("LOCALAPPDATA").map(|home| PathBuf::from(home).join("KeyStitch"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let path = env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/keystitch"));
    path.map(|dir| dir.join("config.toml"))
        .ok_or_else(|| io::Error::other("user configuration directory unavailable"))
}

#[cfg(target_os = "macos")]
mod mac_permissions {
    use core_foundation::{
        base::TCFType,
        boolean::CFBoolean,
        dictionary::{CFDictionary, CFDictionaryRef},
        string::{CFString, CFStringRef},
    };
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        static kAXTrustedCheckOptionPrompt: CFStringRef;
        fn AXIsProcessTrusted() -> u8;
        fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightListenEventAccess() -> u8;
        fn CGPreflightPostEventAccess() -> u8;
        fn CGRequestListenEventAccess() -> u8;
        fn CGRequestPostEventAccess() -> u8;
    }
    pub(super) fn check(request: bool) -> bool {
        unsafe {
            if AXIsProcessTrusted() == 0 {
                if request {
                    let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
                    let options =
                        CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
                    AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
                }
                return false;
            }
            if request {
                if CGPreflightListenEventAccess() == 0 {
                    CGRequestListenEventAccess();
                }
                if CGPreflightPostEventAccess() == 0 {
                    CGRequestPostEventAccess();
                }
            }
            CGPreflightListenEventAccess() != 0 && CGPreflightPostEventAccess() != 0
        }
    }
}
