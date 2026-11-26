//! Unpaired network smoke test. It does not print QR data, pair, or send.
use whatsapp_rust::prelude::*;
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let dir = std::env::temp_dir().join(format!("whatsup-probe-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let store = SqliteStore::open(dir.join("protocol.sqlite").to_str().unwrap()).await?;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let bot = Bot::builder()
        .with_backend(store)
        .on_qr_code(move |_qr, timeout| {
            let sender = sender.clone();
            async move {
                let _ = sender.send(timeout.as_secs()).await;
            }
        })
        .build()
        .await?;
    let handle = bot.spawn();
    let result = tokio::time::timeout(std::time::Duration::from_secs(60), receiver.recv()).await;
    let _ = handle.shutdown().await;
    tokio::fs::remove_dir_all(dir).await?;
    match result {
        Ok(Some(seconds)) => {
            println!(
                "PASS unpaired handshake: QR received with {seconds}s expiry; QR discarded; no pairing or send performed"
            );
            Ok(())
        }
        _ => anyhow::bail!("network handshake did not produce a QR within 60 seconds"),
    }
}
