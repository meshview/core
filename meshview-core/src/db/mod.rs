// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The database, and the line between what is true of any of them and what is
//! true of each.
//!
//! SQLite always, and PostgreSQL with the `postgres` feature. Everything that
//! knows which one it is talking to — connection options, the catalogue, the
//! migrations, the SQL — lives in [`sqlite`] or [`postgres`]. What sits here is
//! what the rest of the program reasons about whichever database it is, and a
//! [`Pool`] that is one or the other.

#[cfg(feature = "postgres")]
pub mod postgres;
pub mod sqlite;
pub mod write;

use crate::config::DatabaseUrl;
use anyhow::{Result, bail};
use sqlx::SqlitePool;
use std::fmt;
use std::path::Path;

/// Connections to the database, whichever it is.
#[derive(Debug, Clone)]
pub enum Pool {
    Sqlite(SqlitePool),
    #[cfg(feature = "postgres")]
    Postgres(sqlx::PgPool),
}

impl From<SqlitePool> for Pool {
    fn from(pool: SqlitePool) -> Self {
        Self::Sqlite(pool)
    }
}

impl From<&SqlitePool> for Pool {
    fn from(pool: &SqlitePool) -> Self {
        Self::Sqlite(pool.clone())
    }
}

impl From<&Pool> for Pool {
    fn from(pool: &Pool) -> Self {
        pool.clone()
    }
}

/// Refuses PostgreSQL in a build without it.
#[cfg(not(feature = "postgres"))]
fn no_postgres() -> anyhow::Error {
    anyhow::anyhow!(
        "this build of Meshview Core has no PostgreSQL support: use a SQLite connection string, or \
         a build with the `postgres` feature"
    )
}

/// The versions of the migrations this build carries, in order. Both databases
/// carry the same steps under the same numbers.
pub fn known_versions(database: &DatabaseUrl) -> Vec<i64> {
    match database {
        DatabaseUrl::Sqlite(_) => sqlite::known_versions(),
        #[cfg(feature = "postgres")]
        DatabaseUrl::Postgres(_) => postgres::known_versions(),
        #[cfg(not(feature = "postgres"))]
        DatabaseUrl::Postgres(_) => Vec::new(),
    }
}

/// Opens the database for writing, creating what it can, and brings its schema
/// up to date.
pub async fn open_for_writing(database: &DatabaseUrl) -> Result<Pool> {
    match database {
        DatabaseUrl::Sqlite(path) => Ok(Pool::Sqlite(sqlite::open_for_writing(path).await?)),
        #[cfg(feature = "postgres")]
        DatabaseUrl::Postgres(url) => Ok(Pool::Postgres(
            postgres::open_for_writing(url, &database.to_string()).await?,
        )),
        #[cfg(not(feature = "postgres"))]
        DatabaseUrl::Postgres(_) => Err(no_postgres()),
    }
}

/// Opens the database for reading, without ever changing it. `None` while a
/// SQLite file is not there yet.
pub async fn open_for_reading(database: &DatabaseUrl) -> Result<Option<Pool>> {
    match database {
        DatabaseUrl::Sqlite(path) => Ok(sqlite::open_for_reading(path).await?.map(Pool::Sqlite)),
        #[cfg(feature = "postgres")]
        DatabaseUrl::Postgres(url) => Ok(Some(Pool::Postgres(
            postgres::open_for_reading(url, &database.to_string()).await?,
        ))),
        #[cfg(not(feature = "postgres"))]
        DatabaseUrl::Postgres(_) => Err(no_postgres()),
    }
}

/// Opens one read connection that does not warn about slow statements.
pub async fn open_quietly_for_reading(database: &DatabaseUrl) -> Result<Pool> {
    match database {
        DatabaseUrl::Sqlite(path) => {
            Ok(Pool::Sqlite(sqlite::open_quietly_for_reading(path).await?))
        }
        #[cfg(feature = "postgres")]
        DatabaseUrl::Postgres(url) => Ok(Pool::Postgres(
            postgres::open_quietly_for_reading(url, &database.to_string()).await?,
        )),
        #[cfg(not(feature = "postgres"))]
        DatabaseUrl::Postgres(_) => Err(no_postgres()),
    }
}

/// What the database holds, read from its catalogue.
pub async fn inspect(pool: &Pool) -> Result<Schema> {
    match pool {
        Pool::Sqlite(pool) => sqlite::inspect(pool).await,
        #[cfg(feature = "postgres")]
        Pool::Postgres(pool) => postgres::inspect(pool).await,
    }
}

/// Closes the writer: for SQLite, folding its log back in first.
pub async fn close_writer(pool: Pool) {
    match pool {
        Pool::Sqlite(pool) => sqlite::close_writer(pool).await,
        #[cfg(feature = "postgres")]
        Pool::Postgres(pool) => pool.close().await,
    }
}

/// Closes a pool that only read, waiting for its connections.
pub async fn close_reader(pool: Pool) {
    match pool {
        Pool::Sqlite(pool) => sqlite::close_reader(pool).await,
        #[cfg(feature = "postgres")]
        Pool::Postgres(pool) => pool.close().await,
    }
}

/// Copies the database to `output`. Only for SQLite: PostgreSQL has its own
/// tools for that, which do it better than anything here could.
pub async fn backup(database: &DatabaseUrl, output: &Path) -> Result<u64> {
    match database {
        DatabaseUrl::Sqlite(path) => sqlite::backup(path, output).await,
        DatabaseUrl::Postgres(_) => bail!(
            "meshview-core backup copies SQLite databases; back PostgreSQL up with its own tools, \
             such as pg_dump"
        ),
    }
}

/// Hands a read to the module of the database the pool is on.
macro_rules! on {
    ($self:ident, $name:ident ( $($arg:expr),* )) => {
        match &$self.pool {
            Pool::Sqlite(pool) => sqlite::queries::$name(pool $(, $arg)*).await,
            #[cfg(feature = "postgres")]
            Pool::Postgres(pool) => postgres::queries::$name(pool $(, $arg)*).await,
        }
    };
}

/// Reading the database, for the web server and the API.
///
/// Every query the web side makes is a method here, and nothing outside `db`
/// writes SQL. Each hands over to the queries of the database the pool is on,
/// and nothing that calls it needs to know which.
#[derive(Debug, Clone)]
pub struct Reader {
    pool: Pool,
}

impl Reader {
    pub fn new(pool: impl Into<Pool>) -> Self {
        Self { pool: pool.into() }
    }

    /// The pool, for closing it.
    pub fn pool(&self) -> &Pool {
        &self.pool
    }

    /// What the database takes on disk, where the database itself says: in
    /// PostgreSQL. A SQLite database is a file, and its size the file's.
    pub async fn size(&self) -> Result<Option<u64>> {
        match &self.pool {
            Pool::Sqlite(_) => Ok(None),
            #[cfg(feature = "postgres")]
            Pool::Postgres(pool) => postgres::queries::size(pool).await,
        }
    }

    /// When the latest packet arrived, if there is any.
    pub async fn last_import_us(&self) -> Result<Option<i64>> {
        on!(self, last_import_us())
    }

    /// The latest run of a daily job, if it has run.
    pub async fn latest_job_run(&self, job: &str) -> Result<Option<JobRun>> {
        on!(self, latest_job_run(job))
    }
}

/// A row of `job_run`: one run of a daily job.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct JobRun {
    pub job: String,
    pub status: String,
    pub started_us: i64,
    pub finished_us: Option<i64>,
    /// JSON, the job's own.
    pub details: Option<String>,
    pub error: Option<String>,
}

/// What a database holds, as far as its schema goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Schema {
    /// Nothing at all: a new file, about to be built from scratch.
    Empty,
    /// Already ours, with these migrations applied, in order.
    Migrated { applied: Vec<i64> },
    /// Tables, but not ours. Not something to write over.
    Unknown,
}

/// How a database's schema compares with what this build expects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compatibility {
    /// Exactly what this build was written against.
    Current,
    /// Not there yet. A writer would migrate it; a reader waits for that.
    Behind,
    /// Migrated by a newer build than this one, which this one cannot be trusted
    /// to understand.
    Ahead { latest_known: i64, found: i64 },
    /// Something that cannot become current by migrating, and why.
    Incompatible(String),
}

impl Schema {
    /// Compares this schema with the migrations a build carries.
    pub fn compatibility(&self, known: &[i64]) -> Compatibility {
        let latest_known = known.last().copied().unwrap_or(0);
        match self {
            Self::Empty => Compatibility::Behind,
            Self::Migrated { applied } => {
                let found = applied.last().copied().unwrap_or(0);
                if found > latest_known {
                    Compatibility::Ahead {
                        latest_known,
                        found,
                    }
                } else if applied.as_slice() == known {
                    Compatibility::Current
                } else {
                    Compatibility::Behind
                }
            }
            Self::Unknown => Compatibility::Incompatible(
                "this database has tables but was not created by Meshview Core: refusing to touch it"
                    .to_string(),
            ),
        }
    }
}

impl fmt::Display for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "empty"),
            Self::Migrated { applied } => match applied.last() {
                Some(last) => write!(f, "Meshview Core at migration {last}"),
                None => write!(f, "Meshview Core with no migrations applied"),
            },
            Self::Unknown => write!(f, "not a Meshview Core database"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KNOWN: &[i64] = &[1, 2];

    #[test]
    fn migrated_databases_are_compared_with_what_this_build_knows() {
        let at = |applied: &[i64]| Schema::Migrated {
            applied: applied.to_vec(),
        };

        assert_eq!(at(&[1, 2]).compatibility(KNOWN), Compatibility::Current);
        assert_eq!(at(&[1]).compatibility(KNOWN), Compatibility::Behind);
        assert_eq!(
            at(&[1, 2, 3]).compatibility(KNOWN),
            Compatibility::Ahead {
                latest_known: 2,
                found: 3
            }
        );
        assert_eq!(Schema::Empty.compatibility(KNOWN), Compatibility::Behind);
        assert!(matches!(
            Schema::Unknown.compatibility(KNOWN),
            Compatibility::Incompatible(_)
        ));
    }
}
