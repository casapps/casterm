use std::{
    future::Future,
    net::{IpAddr, SocketAddr},
    path::Path,
    pin::Pin,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use sqlx::{
    Row, Sqlite, SqliteConnection, SqlitePool,
    pool::PoolConnection,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

use crate::support::error::{CastermError, Result};

pub struct SqliteStore {
    read_pool: Option<SqlitePool>,
    write_pool: Option<SqlitePool>,
    remote: Option<LibsqlClient>,
}

pub struct LibsqlClient {
    http: reqwest::Client,
    pipeline_url: String,
    token: String,
}

impl LibsqlClient {
    pub async fn new(url: &str, token: &str) -> Result<Self> {
        if url.is_empty() || token.is_empty() {
            return Err(CastermError::Config(
                "libSQL requires a database URL and token".into(),
            ));
        }
        let base = url
            .strip_prefix("libsql://")
            .map(|host| format!("https://{host}"))
            .unwrap_or_else(|| url.to_owned());
        let parsed = reqwest::Url::parse(&base)
            .map_err(|_| CastermError::Config("invalid libSQL database URL".into()))?;
        if parsed.query().is_some() || !parsed.username().is_empty() || parsed.password().is_some()
        {
            return Err(CastermError::Config(
                "libSQL URL credentials and query options are not accepted; use db.token".into(),
            ));
        }
        if parsed.scheme() != "https" && parsed.scheme() != "http" {
            return Err(CastermError::Config(
                "libSQL URL must use libsql://, https://, or restricted http://".into(),
            ));
        }
        let private_http_target = if parsed.scheme() == "http" {
            Some(validate_private_http_host(&parsed).await?)
        } else {
            None
        };
        if rustls::crypto::CryptoProvider::get_default().is_none()
            && rustls::crypto::aws_lc_rs::default_provider()
                .install_default()
                .is_err()
            && rustls::crypto::CryptoProvider::get_default().is_none()
        {
            return Err(CastermError::Config(
                "cannot initialize the TLS crypto provider".into(),
            ));
        }
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none());
        if let Some((host, address)) = private_http_target {
            builder = builder.resolve(&host, address);
        }
        let http = builder
            .build()
            .map_err(|_| CastermError::Config("cannot initialize libSQL HTTP client".into()))?;
        Ok(Self {
            http,
            pipeline_url: format!("{}/v2/pipeline", base.trim_end_matches('/')),
            token: token.to_owned(),
        })
    }

    async fn execute(&self, sql: &str, args: Vec<Value>) -> Result<Vec<Vec<Value>>> {
        let responses = self.execute_batch(&[(sql, args)]).await?;
        Ok(responses.into_iter().next().unwrap_or_default())
    }

    async fn execute_batch(
        &self,
        statements: &[(&str, Vec<Value>)],
    ) -> Result<Vec<Vec<Vec<Value>>>> {
        let mut requests = statements
            .iter()
            .map(|(sql, args)| {
                json!({
                    "type": "execute",
                    "stmt": { "sql": sql, "args": args }
                })
            })
            .collect::<Vec<_>>();
        requests.push(json!({ "type": "close" }));
        let response: Value = self
            .http
            .post(&self.pipeline_url)
            .bearer_auth(&self.token)
            .json(&json!({ "requests": requests }))
            .send()
            .await
            .map_err(|_| CastermError::Config("libSQL request failed".into()))?
            .error_for_status()
            .map_err(|_| CastermError::Config("libSQL returned an unsuccessful response".into()))?
            .json()
            .await
            .map_err(|_| CastermError::Config("libSQL returned an invalid response".into()))?;
        let results = response["results"].as_array().ok_or_else(|| {
            CastermError::Config("libSQL response omitted pipeline results".into())
        })?;
        let mut rows = Vec::with_capacity(statements.len());
        for result in results.iter().take(statements.len()) {
            if result["type"] != "ok" {
                return Err(CastermError::Config("libSQL statement failed".into()));
            }
            rows.push(
                result["response"]["result"]["rows"]
                    .as_array()
                    .map(|values| {
                        values
                            .iter()
                            .map(|row| row.as_array().cloned().unwrap_or_default())
                            .collect()
                    })
                    .unwrap_or_default(),
            );
        }
        if rows.len() != statements.len() {
            return Err(CastermError::Config(
                "libSQL pipeline returned incomplete results".into(),
            ));
        }
        Ok(rows)
    }
}

async fn validate_private_http_host(url: &reqwest::Url) -> Result<(String, SocketAddr)> {
    let host = url
        .host_str()
        .ok_or_else(|| CastermError::Config("libSQL URL has no host".into()))?;
    let port = url.port_or_known_default().unwrap_or(80);
    let addresses = if let Ok(address) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(address, port)]
    } else {
        tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| CastermError::Config("libSQL HTTP host could not be resolved".into()))?
            .collect::<Vec<_>>()
    };
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|address| !is_private_address(address.ip()))
    {
        return Err(CastermError::Config(
            "plain HTTP libSQL is allowed only for loopback or private-network hosts".into(),
        ));
    }
    Ok((host.to_owned(), addresses[0]))
}

fn is_private_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.is_loopback() || address.is_private(),
        IpAddr::V6(address) => address.is_loopback() || address.octets()[0] & 0xfe == 0xfc,
    }
}

impl SqliteStore {
    pub async fn learned_origins(&self) -> Result<Vec<(String, Option<String>, u64)>> {
        if let Some(remote) = &self.remote {
            let rows = remote
                .execute(
                    "SELECT host, scheme, observed_at FROM srv_learned_origins ORDER BY observed_at DESC",
                    Vec::new(),
                )
                .await?;
            return Ok(rows
                .iter()
                .filter_map(|row| {
                    Some((
                        hrana_text(row.first()?)?,
                        hrana_nullable_text(row.get(1)?),
                        hrana_integer(row.get(2)?)?.max(0) as u64,
                    ))
                })
                .collect());
        }
        let pool = self
            .read_pool
            .as_ref()
            .ok_or_else(|| CastermError::Config("SQLite read pool is unavailable".into()))?;
        let rows = sqlx::query(
            "SELECT host, scheme, observed_at FROM learned_origins ORDER BY observed_at DESC",
        )
        .fetch_all(pool)
        .await
        .map_err(database_error)?;
        rows.into_iter()
            .map(|row| {
                Ok((
                    row.try_get("host").map_err(database_error)?,
                    row.try_get("scheme").map_err(database_error)?,
                    row.try_get::<i64, _>("observed_at")
                        .map_err(database_error)?
                        .max(0) as u64,
                ))
            })
            .collect()
    }

    pub async fn record_learned_origin(&self, host: &str, scheme: Option<&str>) -> Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or_default();
        if let Some(remote) = &self.remote {
            let sql = "INSERT INTO srv_learned_origins(host, scheme, observed_at) VALUES(?1, ?2, ?3) ON CONFLICT(host) DO UPDATE SET scheme=COALESCE(excluded.scheme, srv_learned_origins.scheme), observed_at=CASE WHEN excluded.observed_at - srv_learned_origins.observed_at >= 60 THEN excluded.observed_at ELSE srv_learned_origins.observed_at END";
            remote
                .execute(sql, vec![json!(host), json!(scheme), json!(now)])
                .await?;
            return Ok(());
        }
        self.write(|connection| {
            let host = host.to_owned();
            let scheme = scheme.map(str::to_owned);
            Box::pin(async move {
                sqlx::query("INSERT INTO learned_origins(host, scheme, observed_at) VALUES(?, ?, ?) ON CONFLICT(host) DO UPDATE SET scheme=COALESCE(excluded.scheme, learned_origins.scheme), observed_at=CASE WHEN excluded.observed_at - learned_origins.observed_at >= 60 THEN excluded.observed_at ELSE learned_origins.observed_at END")
                    .bind(host)
                    .bind(scheme)
                    .bind(now)
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .await
    }

    pub async fn open(path: &Path) -> Result<Self> {
        let parent = path.parent().ok_or_else(|| {
            CastermError::Config("database path must have a parent directory".into())
        })?;
        std::fs::create_dir_all(parent).map_err(|error| {
            CastermError::Config(format!("cannot create database directory: {error}"))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).map_err(
                |error| CastermError::Config(format!("cannot secure database directory: {error}")),
            )?;
        }
        let path = path
            .canonicalize()
            .or_else(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    Ok(path.to_path_buf())
                } else {
                    Err(error)
                }
            })
            .map_err(|error| CastermError::Config(format!("invalid database path: {error}")))?;
        let mut file_options = std::fs::OpenOptions::new();
        file_options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            file_options.mode(0o600);
        }
        match file_options.open(&path) {
            Ok(file) => file.sync_all().map_err(|error| {
                CastermError::Config(format!("cannot sync database file: {error}"))
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(CastermError::Config(format!(
                    "cannot create database file: {error}"
                )));
            }
        }
        let base = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(10));
        let write = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(base.clone())
            .await
            .map_err(database_error)?;
        let journal: String = tokio::time::timeout(
            Duration::from_secs(5),
            sqlx::query_scalar("PRAGMA journal_mode").fetch_one(&write),
        )
        .await
        .map_err(|_| CastermError::Config("database journal mode check timed out".into()))?
        .map_err(database_error)?;
        if !journal.eq_ignore_ascii_case("wal") {
            return Err(CastermError::Config(format!(
                "SQLite WAL mode is unavailable for {}",
                path.display()
            )));
        }
        let read_options = base.pragma("query_only", "ON");
        let read = SqlitePoolOptions::new()
            .max_connections(25)
            .min_connections(1)
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(read_options)
            .await
            .map_err(database_error)?;
        let open_connections = u64::from(read.size()) + u64::from(write.size());
        let idle_connections = read.num_idle() as u64 + write.num_idle() as u64;
        super::metrics::MetricsRuntime::global_database_connections(
            open_connections,
            open_connections.saturating_sub(idle_connections),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(
                |error| CastermError::Config(format!("cannot secure database file: {error}")),
            )?;
        }
        Ok(Self {
            read_pool: Some(read),
            write_pool: Some(write),
            remote: None,
        })
    }

    pub async fn open_remote(url: &str, token: &str) -> Result<Self> {
        Ok(Self {
            read_pool: None,
            write_pool: None,
            remote: Some(LibsqlClient::new(url, token).await?),
        })
    }

    pub async fn ensure_schema(&self) -> Result<()> {
        if let Some(remote) = &self.remote {
            let statements = std::iter::once(("BEGIN IMMEDIATE".to_owned(), Vec::new()))
                .chain(
                    CREATE_TABLES
                        .iter()
                        .map(|sql| (prefixed_sql(sql), Vec::new())),
                )
                .chain(
                    CREATE_INDEXES
                        .iter()
                        .map(|sql| (prefixed_sql(sql), Vec::new())),
                )
                .chain(std::iter::once(("COMMIT".to_owned(), Vec::new())))
                .collect::<Vec<_>>();
            let statements = statements
                .iter()
                .map(|(sql, args)| (sql.as_str(), args.clone()))
                .collect::<Vec<_>>();
            remote.execute_batch(&statements).await?;
            let columns = remote
                .execute("PRAGMA table_info(srv_system_users)", Vec::new())
                .await?;
            if !columns.iter().any(|row| {
                row.get(1)
                    .and_then(hrana_text)
                    .is_some_and(|name| name == "token_generation")
            }) {
                remote
                    .execute(
                        "ALTER TABLE srv_system_users ADD COLUMN token_generation INTEGER NOT NULL DEFAULT 0",
                        Vec::new(),
                    )
                    .await?;
            }
            return Ok(());
        }
        self.write(|connection| {
            Box::pin(async move {
                for statement in CREATE_TABLES.iter().copied() {
                    execute_audited_schema_statement(connection, statement).await?;
                }
                for statement in CREATE_INDEXES.iter().copied() {
                    execute_audited_schema_statement(connection, statement).await?;
                }
                Ok(())
            })
        })
        .await?;
        let columns =
            sqlx::query("PRAGMA table_info(system_users)")
                .fetch_all(self.read_pool.as_ref().ok_or_else(|| {
                    CastermError::Config("SQLite read pool is unavailable".into())
                })?)
                .await
                .map_err(database_error)?;
        if !columns.iter().any(|row| {
            row.try_get::<String, _>("name")
                .is_ok_and(|name| name == "token_generation")
        }) {
            sqlx::query(
                "ALTER TABLE system_users ADD COLUMN token_generation INTEGER NOT NULL DEFAULT 0",
            )
            .execute(
                self.write_pool.as_ref().ok_or_else(|| {
                    CastermError::Config("SQLite write pool is unavailable".into())
                })?,
            )
            .await
            .map_err(database_error)?;
        }
        Ok(())
    }

    pub async fn find_system_user(
        &self,
        token_hash: &str,
    ) -> Result<Option<(String, String, String)>> {
        let _metric = super::metrics::DatabaseTimer::new("select", "system_users");
        if let Some(remote) = &self.remote {
            let table = table_name("system_users");
            let rows = remote
                .execute(
                    &format!("SELECT username, uid, token_hash FROM {table} WHERE token_hash = ? AND status = 'active'"),
                    vec![json!({"type":"text", "value":token_hash})],
                )
                .await?;
            return Ok(rows.first().and_then(|row| {
                Some((
                    hrana_text(row.first()?)?,
                    hrana_text(row.get(1)?)?,
                    hrana_text(row.get(2)?)?,
                ))
            }));
        }
        let read = self
            .read_pool
            .as_ref()
            .ok_or_else(|| CastermError::Config("SQLite read pool is unavailable".into()))?;
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            sqlx::query_as::<_, (String, String, String)>(
                "SELECT username, uid, token_hash FROM system_users WHERE token_hash = ? AND status = 'active'",
            )
            .bind(token_hash)
            .fetch_optional(read),
        )
        .await
        .map_err(|_| CastermError::Config("system-user lookup timed out".into()))?
        .map_err(database_error)?;
        Ok(result)
    }

    pub async fn touch_system_user(&self, username: &str) -> Result<()> {
        let _metric = super::metrics::DatabaseTimer::new("update", "system_users");
        if let Some(remote) = &self.remote {
            let table = table_name("system_users");
            remote.execute(
                &format!("UPDATE {table} SET last_used_at = strftime('%s','now') WHERE username = ? AND (last_used_at IS NULL OR last_used_at < strftime('%s','now') - 60)"),
                vec![json!({"type":"text", "value":username})],
            ).await?;
            return Ok(());
        }
        let username = username.to_owned();
        self.write(move |connection| {
            let username = username.clone();
            Box::pin(async move {
                sqlx::query("UPDATE system_users SET last_used_at = strftime('%s','now') WHERE username = ? AND (last_used_at IS NULL OR last_used_at < strftime('%s','now') - 60)")
                    .bind(username)
                    .execute(connection)
                    .await?;
                Ok(())
            })
        }).await
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "token lifecycle routes are tracked in TODO.AI.md")
    )]
    pub async fn enroll_system_user(
        &self,
        username: &str,
        uid: &str,
        token_hash: &str,
    ) -> Result<()> {
        if username.is_empty()
            || uid.is_empty()
            || token_hash.len() != 64
            || !token_hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(CastermError::Config(
                "invalid system-user enrollment data".into(),
            ));
        }
        let _metric = super::metrics::DatabaseTimer::new("insert", "system_users");
        if let Some(remote) = &self.remote {
            let table = table_name("system_users");
            remote.execute(
                &format!("INSERT INTO {table} (username, uid, token_hash, created_at, status) VALUES (?, ?, ?, strftime('%s','now'), 'active') ON CONFLICT(username) DO UPDATE SET uid = excluded.uid, token_hash = excluded.token_hash, rotated_at = strftime('%s','now'), status = 'active'"),
                vec![json!({"type":"text", "value":username}), json!({"type":"text", "value":uid}), json!({"type":"text", "value":token_hash})],
            ).await?;
            return Ok(());
        }
        let username = username.to_owned();
        let uid = uid.to_owned();
        let token_hash = token_hash.to_owned();
        self.write(move |connection| {
            let username = username.clone();
            let uid = uid.clone();
            let token_hash = token_hash.clone();
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO system_users (username, uid, token_hash, created_at, status) VALUES (?, ?, ?, strftime('%s','now'), 'active') ON CONFLICT(username) DO UPDATE SET uid = excluded.uid, token_hash = excluded.token_hash, rotated_at = strftime('%s','now'), status = 'active'",
                )
                .bind(username)
                .bind(uid)
                .bind(token_hash)
                .execute(connection)
                .await?;
                Ok(())
            })
        }).await
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "token lifecycle routes are tracked in TODO.AI.md")
    )]
    pub async fn disable_system_user(&self, username: &str) -> Result<()> {
        if username.is_empty() {
            return Err(CastermError::Config(
                "invalid system-user disable request".into(),
            ));
        }
        let _metric = super::metrics::DatabaseTimer::new("update", "system_users");
        if let Some(remote) = &self.remote {
            let table = table_name("system_users");
            remote
                .execute(
                    &format!(
                        "UPDATE {table} SET token_hash = NULL, status = 'disabled' WHERE username = ?"
                    ),
                    vec![json!({"type":"text", "value":username})],
                )
                .await?;
            return Ok(());
        }
        let username = username.to_owned();
        self.write(move |connection| {
            let username = username.clone();
            Box::pin(async move {
                sqlx::query(
                    "UPDATE system_users SET token_hash = NULL, status = 'disabled' WHERE username = ?",
                )
                .bind(username)
                .execute(connection)
                .await?;
                Ok(())
            })
        })
        .await
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "token lifecycle routes are tracked in TODO.AI.md")
    )]
    pub async fn system_user_has_token(&self, username: &str) -> Result<bool> {
        let _metric = super::metrics::DatabaseTimer::new("select", "system_users");
        if let Some(remote) = &self.remote {
            let table = table_name("system_users");
            let rows = remote
                .execute(
                    &format!("SELECT 1 FROM {table} WHERE username = ? AND token_hash IS NOT NULL AND status = 'active'"),
                    vec![json!({"type":"text", "value":username})],
                )
                .await?;
            return Ok(!rows.is_empty());
        }
        let read = self
            .read_pool
            .as_ref()
            .ok_or_else(|| CastermError::Config("SQLite read pool is unavailable".into()))?;
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            sqlx::query_scalar::<_, i64>(
                "SELECT 1 FROM system_users WHERE username = ? AND token_hash IS NOT NULL AND status = 'active'",
            )
            .bind(username)
            .fetch_optional(read),
        )
        .await
        .map_err(|_| CastermError::Config("system-user lookup timed out".into()))?
        .map_err(database_error)?;
        Ok(result.is_some())
    }

    pub async fn active_system_user_tokens(&self) -> Result<u64> {
        let _metric = super::metrics::DatabaseTimer::new("select", "system_users");
        if let Some(remote) = &self.remote {
            let table = table_name("system_users");
            let rows = remote
                .execute(
                    &format!("SELECT COUNT(*) FROM {table} WHERE token_hash IS NOT NULL AND status = 'active'"),
                    Vec::new(),
                )
                .await?;
            return Ok(rows
                .first()
                .and_then(|row| row.first())
                .and_then(hrana_integer)
                .unwrap_or_default()
                .max(0) as u64);
        }
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM system_users WHERE token_hash IS NOT NULL AND status = 'active'",
        )
        .fetch_one(
            self.read_pool
                .as_ref()
                .ok_or_else(|| CastermError::Config("SQLite read pool is unavailable".into()))?,
        )
        .await
        .map_err(database_error)?;
        Ok(count.max(0) as u64)
    }

    pub async fn mirror_system_user_token(
        &self,
        username: &str,
        uid: &str,
        hash: Option<&str>,
        status: &str,
        generation: u64,
    ) -> Result<()> {
        if username.is_empty()
            || uid.is_empty()
            || !matches!(status, "active" | "disabled")
            || (status == "active") != hash.is_some()
            || hash.is_some_and(|value| {
                value.len() != 64
                    || !value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
        {
            return Err(CastermError::Config(
                "invalid system-user token mirror".into(),
            ));
        }
        let _metric = super::metrics::DatabaseTimer::new("insert", "system_users");
        if let Some(remote) = &self.remote {
            let table = table_name("system_users");
            let arguments = vec![
                json!({"type":"text", "value":username}),
                json!({"type":"text", "value":uid}),
                hash.map_or(
                    json!({"type":"null"}),
                    |value| json!({"type":"text", "value":value}),
                ),
                json!({"type":"integer", "value":generation}),
                json!({"type":"text", "value":status}),
            ];
            remote.execute(
                &format!("INSERT INTO {table} (username,uid,token_hash,token_generation,created_at,status) VALUES (?,?,?,?,strftime('%s','now'),?) ON CONFLICT(username) DO UPDATE SET uid=excluded.uid,token_hash=excluded.token_hash,token_generation=excluded.token_generation,rotated_at=strftime('%s','now'),status=excluded.status WHERE excluded.token_generation > {table}.token_generation"),
                arguments,
            ).await?;
            return Ok(());
        }
        let username = username.to_owned();
        let uid = uid.to_owned();
        let hash = hash.map(str::to_owned);
        let status = status.to_owned();
        self.write(move |connection| {
            let username = username.clone();
            let uid = uid.clone();
            let hash = hash.clone();
            let status = status.clone();
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO system_users (username,uid,token_hash,token_generation,created_at,status) VALUES (?,?,?,?,strftime('%s','now'),?) ON CONFLICT(username) DO UPDATE SET uid=excluded.uid,token_hash=excluded.token_hash,token_generation=excluded.token_generation,rotated_at=strftime('%s','now'),status=excluded.status WHERE excluded.token_generation > system_users.token_generation",
                )
                .bind(username)
                .bind(uid)
                .bind(hash)
                .bind(i64::try_from(generation).unwrap_or(i64::MAX))
                .bind(status)
                .execute(&mut *connection)
                .await?;
                Ok(())
            })
        })
        .await
    }

    pub async fn system_user_token_state(
        &self,
        username: &str,
    ) -> Result<Option<(String, Option<String>, String, u64)>> {
        let _metric = super::metrics::DatabaseTimer::new("select", "system_users");
        if let Some(remote) = &self.remote {
            let table = table_name("system_users");
            let rows = remote
                .execute(
                    &format!("SELECT uid,token_hash,status,token_generation FROM {table} WHERE username = ?"),
                    vec![json!({"type":"text", "value":username})],
                )
                .await?;
            return Ok(rows.first().and_then(|row| {
                Some((
                    hrana_text(row.first()?)?,
                    hrana_nullable_text(row.get(1)?),
                    hrana_text(row.get(2)?)?,
                    hrana_integer(row.get(3)?)?.max(0) as u64,
                ))
            }));
        }
        let read = self
            .read_pool
            .as_ref()
            .ok_or_else(|| CastermError::Config("SQLite read pool is unavailable".into()))?;
        tokio::time::timeout(
            Duration::from_secs(5),
            sqlx::query_as::<_, (String, Option<String>, String, i64)>(
                "SELECT uid,token_hash,status,token_generation FROM system_users WHERE username = ?",
            )
            .bind(username)
            .fetch_optional(read),
        )
        .await
        .map_err(|_| CastermError::Config("system-user lookup timed out".into()))?
        .map_err(database_error)
        .map(|row| row.map(|(uid, hash, status, generation)| {
            (uid, hash, status, generation.max(0) as u64)
        }))
    }

    async fn write<T, F>(&self, mut operation: F) -> Result<T>
    where
        T: Send,
        F: for<'connection> FnMut(
            &'connection mut SqliteConnection,
        ) -> Pin<
            Box<dyn Future<Output = std::result::Result<T, sqlx::Error>> + Send + 'connection>,
        >,
    {
        let write = self
            .write_pool
            .as_ref()
            .ok_or_else(|| CastermError::Config("SQLite write pool is unavailable".into()))?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut last_error = None;
        for attempt in 0..5u32 {
            let wait_started = std::time::Instant::now();
            let acquired = write.acquire().await.map_err(database_error)?;
            super::metrics::MetricsRuntime::global_write_wait(wait_started.elapsed());
            let mut connection = WriteConnectionGuard::new(acquired);
            let result = tokio::time::timeout_at(deadline, async {
                let connection = connection.connection_mut();
                sqlx::query("BEGIN IMMEDIATE")
                    .execute(&mut *connection)
                    .await?;
                let value = operation(&mut *connection).await?;
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok::<_, sqlx::Error>(value)
            })
            .await;
            match result {
                Ok(Ok(value)) => {
                    connection.mark_reusable();
                    return Ok(value);
                }
                Ok(Err(error)) => {
                    let rollback = sqlx::query("ROLLBACK")
                        .execute(connection.connection_mut())
                        .await;
                    connection.mark_reusable_if(rollback.is_ok());
                    if !is_busy(&error) {
                        return Err(database_error(error));
                    }
                    super::metrics::MetricsRuntime::global_sqlite_busy();
                    last_error = Some(error);
                }
                Err(_) => {
                    let rollback = sqlx::query("ROLLBACK")
                        .execute(connection.connection_mut())
                        .await;
                    connection.mark_reusable_if(rollback.is_ok());
                    return Err(CastermError::Config("database write timed out".into()));
                }
            }
            drop(connection);
            if attempt < 4 {
                let jitter = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|duration| u64::from(duration.subsec_nanos()) % 25)
                    .unwrap_or(0);
                let delay = Duration::from_millis((25u64 << attempt) + jitter);
                if tokio::time::Instant::now() + delay >= deadline {
                    break;
                }
                tokio::time::sleep(delay).await;
            }
        }
        Err(last_error.map(database_error).unwrap_or_else(|| {
            CastermError::Config("database write retry deadline elapsed".into())
        }))
    }
}

struct WriteConnectionGuard {
    connection: Option<PoolConnection<Sqlite>>,
    reusable: bool,
}

impl WriteConnectionGuard {
    fn new(connection: PoolConnection<Sqlite>) -> Self {
        Self {
            connection: Some(connection),
            reusable: false,
        }
    }

    fn connection_mut(&mut self) -> &mut SqliteConnection {
        self.connection
            .as_mut()
            .expect("write connection guard must own its connection")
    }

    fn mark_reusable(&mut self) {
        self.reusable = true;
    }

    fn mark_reusable_if(&mut self, reusable: bool) {
        self.reusable = reusable;
    }
}

impl Drop for WriteConnectionGuard {
    fn drop(&mut self) {
        if !self.reusable
            && let Some(connection) = self.connection.take()
        {
            drop(connection.detach());
        }
    }
}

const CREATE_TABLES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS app_secrets (name TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS rate_limits (key TEXT PRIMARY KEY, count INTEGER NOT NULL DEFAULT 1, prev_count INTEGER NOT NULL DEFAULT 0, window_start INTEGER NOT NULL DEFAULT (strftime('%s','now')), updated_at INTEGER NOT NULL DEFAULT (strftime('%s','now')))",
    "CREATE TABLE IF NOT EXISTS audit_log (id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp INTEGER NOT NULL DEFAULT (strftime('%s','now')), level TEXT NOT NULL DEFAULT 'info', category TEXT NOT NULL, action TEXT NOT NULL, actor_ip TEXT, target_type TEXT, target_id TEXT, details TEXT, success INTEGER NOT NULL DEFAULT 1)",
    "CREATE TABLE IF NOT EXISTS learned_origins (host TEXT PRIMARY KEY, scheme TEXT CHECK (scheme IS NULL OR scheme IN ('http', 'https')), first_seen INTEGER NOT NULL DEFAULT (strftime('%s','now')), observed_at INTEGER NOT NULL DEFAULT (strftime('%s','now')), source TEXT NOT NULL DEFAULT 'trusted_proxy')",
    "CREATE TABLE IF NOT EXISTS system_users (username TEXT PRIMARY KEY, uid TEXT NOT NULL, token_hash TEXT UNIQUE, created_at INTEGER NOT NULL DEFAULT (strftime('%s','now')), rotated_at INTEGER, last_used_at INTEGER, status TEXT NOT NULL DEFAULT 'active', token_generation INTEGER NOT NULL DEFAULT 0)",
];

const CREATE_INDEXES: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS idx_rate_limits_window ON rate_limits(window_start)",
    "CREATE INDEX IF NOT EXISTS idx_audit_timestamp ON audit_log(timestamp)",
    "CREATE INDEX IF NOT EXISTS idx_audit_category ON audit_log(category)",
    "CREATE INDEX IF NOT EXISTS idx_audit_actor_ip ON audit_log(actor_ip)",
    "CREATE INDEX IF NOT EXISTS idx_audit_target ON audit_log(target_type, target_id)",
    "CREATE INDEX IF NOT EXISTS idx_learned_origins_observed ON learned_origins(observed_at)",
];

// Schema SQL is sourced only from compile-time constants, never request data.
async fn execute_audited_schema_statement(
    connection: &mut SqliteConnection,
    statement: &'static str,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::raw_sql(statement)
        .execute(&mut *connection)
        .await
        .map(|_| ())
}

fn database_error(error: sqlx::Error) -> CastermError {
    CastermError::Config(format!("server database operation failed: {error}"))
}

fn table_name(name: &str) -> String {
    format!("srv_{name}")
}

fn prefixed_sql(sql: &str) -> String {
    let mut value = sql.to_owned();
    for index in [
        "idx_rate_limits_window",
        "idx_audit_timestamp",
        "idx_audit_category",
        "idx_audit_actor_ip",
        "idx_audit_target",
        "idx_learned_origins_observed",
    ] {
        value = value.replace(
            &format!("IF NOT EXISTS {index} "),
            &format!("IF NOT EXISTS srv_{index} "),
        );
    }
    for table in [
        "app_secrets",
        "rate_limits",
        "audit_log",
        "learned_origins",
        "system_users",
    ] {
        value = value.replace(
            &format!("IF NOT EXISTS {table} "),
            &format!("IF NOT EXISTS {} ", table_name(table)),
        );
        value = value.replace(
            &format!(" ON {table}("),
            &format!(" ON {}(", table_name(table)),
        );
    }
    value
}

fn hrana_text(value: &Value) -> Option<String> {
    if value["type"] == "text" {
        value["value"].as_str().map(str::to_owned)
    } else {
        None
    }
}

fn hrana_nullable_text(value: &Value) -> Option<String> {
    (value["type"] == "text")
        .then(|| value["value"].as_str().map(str::to_owned))
        .flatten()
}

fn hrana_integer(value: &Value) -> Option<i64> {
    if value["type"] != "integer" {
        return None;
    }
    value["value"]
        .as_i64()
        .or_else(|| value["value"].as_str()?.parse().ok())
}

fn is_busy(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database) => database
            .code()
            .and_then(|code| code.parse::<i32>().ok())
            .is_some_and(|code| matches!(code & 0xff, 5 | 6)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_address_policy_accepts_loopback_and_private_ranges() {
        for address in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.2",
            "::1",
            "fd00::1",
        ] {
            assert!(is_private_address(address.parse().unwrap()), "{address}");
        }
        for address in ["8.8.8.8", "172.32.0.1", "2001:4860:4860::8888"] {
            assert!(!is_private_address(address.parse().unwrap()), "{address}");
        }
    }

    #[tokio::test]
    async fn libsql_client_validates_credentials_url_and_private_http_policy() {
        assert!(LibsqlClient::new("", "token").await.is_err());
        assert!(LibsqlClient::new("https://db.example", "").await.is_err());
        assert!(LibsqlClient::new("not a url", "token").await.is_err());
        assert!(
            LibsqlClient::new("https://user:pass@db.example", "token")
                .await
                .is_err()
        );
        assert!(
            LibsqlClient::new("https://db.example?token=secret", "token")
                .await
                .is_err()
        );
        assert!(LibsqlClient::new("file:///tmp/db", "token").await.is_err());
        assert!(LibsqlClient::new("http://8.8.8.8", "token").await.is_err());
        assert!(
            LibsqlClient::new("libsql://db.example", "token")
                .await
                .is_ok()
        );
        assert!(
            LibsqlClient::new("http://127.0.0.1:8080", "token")
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn sqlite_schema_and_system_user_token_lifecycle_are_consistent() {
        let directory = tempfile::tempdir().unwrap();
        let database_path = directory.path().join("server.sqlite3");
        let store = SqliteStore::open(&database_path).await.unwrap();
        store.ensure_schema().await.unwrap();
        store.ensure_schema().await.unwrap();

        assert!(
            store
                .enroll_system_user("", "1000", &"a".repeat(64))
                .await
                .is_err()
        );
        assert!(
            store
                .enroll_system_user("alice", "1000", "bad-hash")
                .await
                .is_err()
        );
        assert!(
            store
                .mirror_system_user_token("alice", "1000", Some("BAD"), "active", 1)
                .await
                .is_err()
        );

        let first_hash = "a".repeat(64);
        store
            .enroll_system_user("alice", "1000", &first_hash)
            .await
            .unwrap();
        assert_eq!(
            store.find_system_user(&first_hash).await.unwrap(),
            Some(("alice".into(), "1000".into(), first_hash.clone()))
        );
        assert!(store.system_user_has_token("alice").await.unwrap());
        assert_eq!(store.active_system_user_tokens().await.unwrap(), 1);
        store.touch_system_user("alice").await.unwrap();

        let rotated_hash = "b".repeat(64);
        store
            .mirror_system_user_token("alice", "1001", Some(&rotated_hash), "active", 2)
            .await
            .unwrap();
        store
            .mirror_system_user_token("alice", "1000", Some(&first_hash), "active", 1)
            .await
            .unwrap();
        assert_eq!(
            store.system_user_token_state("alice").await.unwrap(),
            Some((
                "1001".into(),
                Some(rotated_hash.clone()),
                "active".into(),
                2
            ))
        );

        store.disable_system_user("alice").await.unwrap();
        assert!(!store.system_user_has_token("alice").await.unwrap());
        assert_eq!(store.active_system_user_tokens().await.unwrap(), 0);
        assert_eq!(
            store.system_user_token_state("alice").await.unwrap(),
            Some(("1001".into(), None, "disabled".into(), 2))
        );
        assert!(store.disable_system_user("").await.is_err());
        assert_eq!(store.find_system_user(&first_hash).await.unwrap(), None);
    }

    #[tokio::test]
    async fn learned_origin_rows_preserve_the_latest_reported_scheme() {
        let directory = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&directory.path().join("server.db"))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        store
            .record_learned_origin("tenant.example.com", Some("https"))
            .await
            .unwrap();
        store
            .record_learned_origin("tenant.example.com", None)
            .await
            .unwrap();
        let origins = store.learned_origins().await.unwrap();
        assert_eq!(origins.len(), 1);
        assert_eq!(origins[0].0, "tenant.example.com");
        assert_eq!(origins[0].1.as_deref(), Some("https"));
        assert!(origins[0].2 > 0);
    }

    #[test]
    fn remote_database_helpers_validate_hrana_values_and_prefixes() {
        assert_eq!(table_name("system_users"), "srv_system_users");
        assert!(prefixed_sql("CREATE TABLE IF NOT EXISTS system_users (id INTEGER);\nCREATE INDEX IF NOT EXISTS idx_audit_timestamp ON audit_log(timestamp);")
            .contains("srv_idx_audit_timestamp ON srv_audit_log"));
        assert_eq!(
            hrana_text(&json!({"type":"text", "value":"alice"})),
            Some("alice".into())
        );
        assert_eq!(hrana_text(&json!({"type":"integer", "value":3})), None);
        assert_eq!(
            hrana_nullable_text(&json!({"type":"text", "value":"hash"})),
            Some("hash".into())
        );
        assert_eq!(hrana_nullable_text(&json!({"type":"null"})), None);
        assert_eq!(
            hrana_integer(&json!({"type":"integer", "value":3})),
            Some(3)
        );
        assert_eq!(
            hrana_integer(&json!({"type":"integer", "value":"4"})),
            Some(4)
        );
        assert_eq!(hrana_integer(&json!({"type":"text", "value":"4"})), None);
        assert!(!is_busy(&sqlx::Error::RowNotFound));
    }
}
