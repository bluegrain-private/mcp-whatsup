use whatsup::{config::Config, service::Service, store::Store};
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("off,whatsup=info")
        .init();
    let config = Config::from_env()?;
    let store = Store::connect(&config.database_url, &config.encryption_key).await?;
    let bind = config.bind.clone();
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let billing = whatsup::billing::Settings::from_env()?
        .map(|settings| {
            whatsup::billing::Billing::new(store.clone(), config.public_url.clone(), settings)
        })
        .transpose()?;
    axum::serve(
        listener,
        whatsup::api::router_with_billing(Service { store, config }, billing),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    Ok(())
}
async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
