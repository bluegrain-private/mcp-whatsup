use std::{env, path::PathBuf};
#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub public_url: String,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub encryption_key: [u8; 32],
    pub data_dir: PathBuf,
    pub bind: String,
    pub requests_per_minute: i32,
    pub sends_hour: i64,
    pub sends_day: i64,
    pub active_account_limit: i64,
    pub admission_per_minute: u32,
    pub auth_concurrency: usize,
    pub sse_per_grant: usize,
}
impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::load(true)
    }
    pub fn worker_from_env() -> anyhow::Result<Self> {
        Self::load(false)
    }
    fn load(api: bool) -> anyhow::Result<Self> {
        let required = |name: &str| env::var(name).map_err(|_| anyhow::anyhow!("{name} required"));
        let public_url = if api {
            required("PUBLIC_URL")?
        } else {
            "http://localhost".into()
        }
        .trim_end_matches('/')
        .to_owned();
        let issuer = if api {
            required("OIDC_ISSUER")?
        } else {
            "http://localhost".into()
        }
        .trim_end_matches('/')
        .to_owned();
        for s in [&public_url, &issuer] {
            let u = url::Url::parse(s)?;
            anyhow::ensure!(
                u.scheme() == "https"
                    || (u.scheme() == "http"
                        && matches!(u.host_str(), Some("localhost" | "127.0.0.1"))),
                "HTTPS required except local development"
            );
        }
        let bytes = hex::decode(required("ENCRYPTION_KEY")?)?;
        let encryption_key = bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("ENCRYPTION_KEY must be 32 hex-encoded bytes"))?;
        let config = Self {
            database_url: required("DATABASE_URL")?,
            public_url,
            issuer,
            client_id: env::var("OIDC_CLIENT_ID").unwrap_or("whatsup-console".into()),
            client_secret: if api {
                required("OIDC_CLIENT_SECRET")?
            } else {
                String::new()
            },
            encryption_key,
            data_dir: env::var("DATA_DIR").unwrap_or("data".into()).into(),
            bind: env::var("BIND").unwrap_or("0.0.0.0:8080".into()),
            requests_per_minute: env::var("REQUESTS_PER_MINUTE")
                .unwrap_or("60".into())
                .parse()?,
            sends_hour: env::var("SENDS_PER_HOUR").unwrap_or("20".into()).parse()?,
            sends_day: env::var("SENDS_PER_DAY").unwrap_or("100".into()).parse()?,
            active_account_limit: positive("ACTIVE_ACCOUNT_LIMIT", 20)?,
            admission_per_minute: positive("ADMISSION_PER_MINUTE", 1200)?.try_into()?,
            auth_concurrency: positive("AUTH_CONCURRENCY", 32)?.try_into()?,
            sse_per_grant: positive("SSE_PER_GRANT", 2)?.try_into()?,
        };
        anyhow::ensure!(
            config.requests_per_minute > 0 && config.sends_hour > 0 && config.sends_day > 0,
            "rate limits must be positive"
        );
        positive("DB_POOL_SIZE", 10)?;
        positive("JOBS_PER_ACCOUNT", 100)?;
        positive("MEDIA_QUOTA_BYTES", 1073741824)?;
        Ok(config)
    }
    pub fn resource(&self) -> String {
        format!("{}/mcp", self.public_url)
    }
}

pub fn positive(name: &str, default: i64) -> anyhow::Result<i64> {
    let n = env::var(name)
        .unwrap_or_else(|_| default.to_string())
        .parse::<i64>()?;
    anyhow::ensure!(n > 0, "{name} must be positive");
    Ok(n)
}
