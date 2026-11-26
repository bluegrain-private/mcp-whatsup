//! PostgreSQL-only SQLx facade. Avoids resolving SQLx's optional SQLite driver,
//! whose native SQLite version conflicts with the pinned WhatsApp provider.
pub use sqlx_core::{
    acquire::Acquire, connection::Connection, error::Error, executor::Executor, row::Row,
    transaction::Transaction,
};
pub use sqlx_core::{migrate, query::query, query_scalar::query_scalar, raw_sql::raw_sql};
pub use sqlx_postgres::{self as postgres, PgConnection, PgPool, Postgres};
