#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let key: [u8; 32] = hex::decode(std::env::var("ENCRYPTION_KEY")?)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("ENCRYPTION_KEY must be 32 hex-encoded bytes"))?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("DATABASE_URL")?)
        .await?;
    let migrator = sqlx::migrate::Migrator::new(std::path::Path::new("migrations")).await?;
    migrator.run(&pool).await?;
    whatsup::store::backfill_outbox(&pool, &key).await?;
    Ok(())
}
