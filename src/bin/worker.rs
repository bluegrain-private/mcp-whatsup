use whatsup::{config::Config, store::Store};
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args().any(|s| s == "--health") {
        let elapsed = std::fs::metadata("/tmp/whatsup-worker-health")?
            .modified()?
            .elapsed()?;
        anyhow::ensure!(
            elapsed < std::time::Duration::from_secs(20),
            "worker heartbeat stale"
        );
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter("off,whatsup=info")
        .init();
    let config = Config::worker_from_env()?;
    // SQLite protocol storage relies on the host's encrypted volume. Set restrictive creation mode.
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn umask(mask: u32) -> u32;
        }
        unsafe {
            umask(0o077);
        }
    }
    let store = Store::connect(&config.database_url, &config.encryption_key).await?;
    let stop = tokio_util::sync::CancellationToken::new();
    let cancel = stop.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
            tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
        }
        cancel.cancel();
    });
    whatsup::worker::run(config, store, stop).await
}
