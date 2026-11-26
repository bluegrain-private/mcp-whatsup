use sqlx::Row;
use std::{borrow::Cow, path::Path};
use uuid::Uuid;
use whatsup::store::Store;
#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL"]
async fn initial_database_upgrades_without_changing_checksums_or_losing_intents() {
    let base = std::env::var("TEST_DATABASE_URL").unwrap();
    let admin = Store::connect(&base, &[7; 32]).await.unwrap();
    let name = format!("upgrade_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin.pool)
        .await
        .unwrap();
    let mut url = url::Url::parse(&base).unwrap();
    url.set_path(&name);
    let store = Store::connect(url.as_str(), &[7; 32]).await.unwrap();
    let all = sqlx::migrate::Migrator::new(Path::new("migrations"))
        .await
        .unwrap();
    let first = sqlx::migrate::Migrator {
        migrations: Cow::Owned(vec![all.migrations[0].clone()]),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    first.run(&store.pool).await.unwrap();
    let checksum: Vec<u8> =
        sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=1")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    let owner = store.user("upgrade-owner").await.unwrap();
    let account = Uuid::new_v4();
    let grant = Uuid::new_v4();
    sqlx::query("INSERT INTO accounts(id,owner_id,expected_phone) VALUES($1,$2,'+18095550123')")
        .bind(account)
        .bind(owner)
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO grants(id,owner_id,client_id,label) VALUES($1,$2,'test','test')")
        .bind(grant)
        .bind(owner)
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO outbox(id,owner_id,account_id,grant_id,idempotency_key,protocol_id,recipient,payload) VALUES($1,$2,$3,$4,'legacy','legacy','+18095550123','{\"text\":\"synthetic\"}')").bind(Uuid::new_v4()).bind(owner).bind(account).bind(grant).execute(&store.pool).await.unwrap();
    for _ in 0..3 {
        sqlx::query("INSERT INTO jobs(id,owner_id,account_id,kind,payload) VALUES($1,$2,$3,'reconnect','{}')").bind(Uuid::new_v4()).bind(owner).bind(account).execute(&store.pool).await.unwrap();
    }
    // A previously linked user receives a full week at upgrade; never backdate
    // that trial to the account's original creation date.
    sqlx::query("UPDATE accounts SET state='connected',phone=expected_phone WHERE id=$1")
        .bind(account)
        .execute(&store.pool)
        .await
        .unwrap();
    all.run(&store.pool).await.unwrap();
    let access = store.workspace_access(owner).await.unwrap();
    assert_eq!(access.state, "trial");
    assert_eq!(
        access.trial_ends_at.unwrap() - access.trial_started_at.unwrap(),
        chrono::Duration::hours(168)
    );
    whatsup::store::backfill_outbox(&store.pool, &[7; 32])
        .await
        .unwrap();
    let row=sqlx::query("SELECT state,payload,request_fingerprint,extract(epoch from queue_expires_at-created_at)::bigint ttl FROM outbox WHERE account_id=$1").bind(account).fetch_one(&store.pool).await.unwrap();
    assert_eq!(row.get::<String, _>("state"), "queued");
    assert_eq!(row.get::<i64, _>("ttl"), 86400);
    assert_eq!(row.get::<Vec<u8>, _>("request_fingerprint").len(), 32);
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE state='queued'")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(remaining, 1);
    let after: Vec<u8> =
        sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=1")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(checksum, after);
    all.run(&store.pool).await.unwrap();
    store.pool.close().await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin.pool)
        .await
        .unwrap();
}
