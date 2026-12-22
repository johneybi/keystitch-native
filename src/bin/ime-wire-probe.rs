use clap::Parser;
use lan_mouse::ime_wire_probe::{Args, run};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tokio::task::LocalSet::new()
        .run_until(run(Args::parse()))
        .await
}
