use prometheus::{
    Counter, CounterVec, Encoder, Gauge, GaugeVec, Histogram, HistogramOpts, HistogramVec, Opts,
    Registry, TextEncoder,
};
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[cfg(not(target_os = "freebsd"))]
use sysinfo::{Disks, System};

use crate::support::error::{CastermError, Result};

pub struct MetricsRuntime {
    registry: Registry,
    requests: CounterVec,
    duration: HistogramVec,
    request_size: HistogramVec,
    response_size: HistogramVec,
    active: Gauge,
    app_info: GaugeVec,
    uptime: Gauge,
    started_at: Instant,
    include_system: bool,
    data_dir: String,
    #[cfg(target_os = "freebsd")]
    freebsd_cpu_ticks: std::sync::Mutex<Option<[u64; libc::CPUSTATES as usize]>>,
    system_cpu: Gauge,
    system_memory_usage: Gauge,
    system_memory_used: Gauge,
    system_memory_total: Gauge,
    system_disk_usage: GaugeVec,
    system_disk_used: GaugeVec,
    system_disk_total: GaugeVec,
    db_queries: CounterVec,
    db_duration: HistogramVec,
    db_connections_open: Gauge,
    db_connections_in_use: Gauge,
    db_errors: CounterVec,
    db_busy: Counter,
    db_write_wait: Histogram,
    auth_attempts: CounterVec,
    ratelimit_requests: CounterVec,
    ratelimit_blocked: CounterVec,
    api_tokens_active: Gauge,
    loki_dropped: Counter,
    instances_created: Counter,
    instances_closed: Counter,
    rust_async_tasks: Gauge,
    include_runtime: bool,
}

static GLOBAL_METRICS: OnceLock<Arc<MetricsRuntime>> = OnceLock::new();

pub struct DatabaseTimer {
    operation: &'static str,
    table: &'static str,
    started: Instant,
}

impl DatabaseTimer {
    pub fn new(operation: &'static str, table: &'static str) -> Self {
        Self {
            operation,
            table,
            started: Instant::now(),
        }
    }
}

impl Drop for DatabaseTimer {
    fn drop(&mut self) {
        MetricsRuntime::global_database_query(
            self.operation,
            self.table,
            self.started.elapsed(),
            None,
        );
    }
}

impl MetricsRuntime {
    pub fn new(config: &super::settings::MetricsSection) -> Result<Self> {
        validate_buckets(&config.duration_buckets, "metrics.duration_buckets")?;
        validate_buckets(&config.size_buckets, "metrics.size_buckets")?;
        let include_system = config.include_system;
        let include_runtime = config.include_runtime;
        let prefix = metric_prefix(env!("CARGO_PKG_NAME"));
        let registry = Registry::new();
        let requests = CounterVec::new(
            Opts::new(
                format!("{prefix}_http_requests_total"),
                "Total number of HTTP requests",
            ),
            &["method", "path", "status"],
        )
        .map_err(metrics_error)?;
        let duration = HistogramVec::new(
            HistogramOpts::new(
                format!("{prefix}_http_request_duration_seconds"),
                "HTTP request duration in seconds",
            )
            .buckets(config.duration_buckets.clone()),
            &["method", "path"],
        )
        .map_err(metrics_error)?;
        let request_size = histogram(
            &prefix,
            "http_request_size_bytes",
            "HTTP request size in bytes",
            config.size_buckets.clone(),
            &["method", "path"],
        )?;
        let response_size = histogram(
            &prefix,
            "http_response_size_bytes",
            "HTTP response size in bytes",
            config.size_buckets.clone(),
            &["method", "path"],
        )?;
        let active = Gauge::new(
            format!("{prefix}_http_active_requests"),
            "Number of requests currently being processed",
        )
        .map_err(metrics_error)?;
        let app_info = GaugeVec::new(
            Opts::new(format!("{prefix}_app_info"), "Application information"),
            &["version", "commit", "build_date", "rust_version"],
        )
        .map_err(metrics_error)?;
        let uptime = Gauge::new(
            format!("{prefix}_app_uptime_seconds"),
            "Seconds since application start",
        )
        .map_err(metrics_error)?;
        let system_cpu = Gauge::new(
            format!("{prefix}_system_cpu_usage_percent"),
            "Current system CPU usage percentage",
        )
        .map_err(metrics_error)?;
        let system_memory_usage = Gauge::new(
            format!("{prefix}_system_memory_usage_percent"),
            "Current system memory usage percentage",
        )
        .map_err(metrics_error)?;
        let system_memory_used = Gauge::new(
            format!("{prefix}_system_memory_used_bytes"),
            "System memory currently in use",
        )
        .map_err(metrics_error)?;
        let system_memory_total = Gauge::new(
            format!("{prefix}_system_memory_total_bytes"),
            "Total system memory",
        )
        .map_err(metrics_error)?;
        let system_disk_usage = GaugeVec::new(
            Opts::new(
                format!("{prefix}_system_disk_usage_percent"),
                "Disk usage percentage for the application data directory",
            ),
            &["path"],
        )
        .map_err(metrics_error)?;
        let system_disk_used = GaugeVec::new(
            Opts::new(
                format!("{prefix}_system_disk_used_bytes"),
                "Disk space used for the application data directory",
            ),
            &["path"],
        )
        .map_err(metrics_error)?;
        let system_disk_total = GaugeVec::new(
            Opts::new(
                format!("{prefix}_system_disk_total_bytes"),
                "Total disk space for the application data directory",
            ),
            &["path"],
        )
        .map_err(metrics_error)?;
        let db_queries = CounterVec::new(
            Opts::new(
                format!("{prefix}_db_queries_total"),
                "Total database queries",
            ),
            &["operation", "table"],
        )
        .map_err(metrics_error)?;
        let db_duration = histogram(
            &prefix,
            "db_query_duration_seconds",
            "Database query duration in seconds",
            vec![0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0],
            &["operation", "table"],
        )?;
        let db_connections_open = Gauge::new(
            format!("{prefix}_db_connections_open"),
            "Number of open database connections",
        )
        .map_err(metrics_error)?;
        let db_connections_in_use = Gauge::new(
            format!("{prefix}_db_connections_in_use"),
            "Number of database connections actively in use",
        )
        .map_err(metrics_error)?;
        let db_errors = CounterVec::new(
            Opts::new(format!("{prefix}_db_errors_total"), "Total database errors"),
            &["operation", "error_type"],
        )
        .map_err(metrics_error)?;
        let db_busy = Counter::new(
            format!("{prefix}_db_busy_total"),
            "SQLite writes retried after a busy or locked error",
        )
        .map_err(metrics_error)?;
        let db_write_wait = Histogram::with_opts(
            HistogramOpts::new(
                format!("{prefix}_db_write_wait_seconds"),
                "Time a write waited for the single write handle and file lock",
            )
            .buckets(vec![
                0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
            ]),
        )
        .map_err(metrics_error)?;
        let auth_attempts = CounterVec::new(
            Opts::new(
                format!("{prefix}_auth_attempts_total"),
                "Total authentication attempts",
            ),
            &["method", "status"],
        )
        .map_err(metrics_error)?;
        let ratelimit_requests = CounterVec::new(
            Opts::new(
                format!("{prefix}_ratelimit_requests_total"),
                "Requests evaluated by rate limiters",
            ),
            &["limit", "status"],
        )
        .map_err(metrics_error)?;
        let ratelimit_blocked = CounterVec::new(
            Opts::new(
                format!("{prefix}_ratelimit_blocked_total"),
                "Requests blocked by rate limiters",
            ),
            &["limit"],
        )
        .map_err(metrics_error)?;
        let api_tokens_active = Gauge::new(
            format!("{prefix}_api_tokens_active"),
            "Number of active API tokens",
        )
        .map_err(metrics_error)?;
        let loki_dropped = Counter::new(
            format!("{prefix}_loki_dropped_events_total"),
            "Loki events dropped because the bounded queue was full",
        )
        .map_err(metrics_error)?;
        let instances_created = Counter::new(
            format!("{prefix}_instances_created_total"),
            "Total named terminal instances created through browser access",
        )
        .map_err(metrics_error)?;
        let instances_closed = Counter::new(
            format!("{prefix}_instances_closed_total"),
            "Total named terminal instances closed through browser access",
        )
        .map_err(metrics_error)?;
        let rust_async_tasks = Gauge::new(
            format!("{prefix}_rust_async_tasks"),
            "Current number of live Tokio tasks",
        )
        .map_err(metrics_error)?;
        registry
            .register(Box::new(requests.clone()))
            .map_err(metrics_error)?;
        registry
            .register(Box::new(duration.clone()))
            .map_err(metrics_error)?;
        registry
            .register(Box::new(request_size.clone()))
            .map_err(metrics_error)?;
        registry
            .register(Box::new(response_size.clone()))
            .map_err(metrics_error)?;
        registry
            .register(Box::new(active.clone()))
            .map_err(metrics_error)?;
        registry
            .register(Box::new(app_info.clone()))
            .map_err(metrics_error)?;
        registry
            .register(Box::new(uptime.clone()))
            .map_err(metrics_error)?;
        for collector in [
            Box::new(db_queries.clone()) as Box<dyn prometheus::core::Collector>,
            Box::new(db_duration.clone()),
            Box::new(db_connections_open.clone()),
            Box::new(db_connections_in_use.clone()),
            Box::new(db_errors.clone()),
            Box::new(db_busy.clone()),
            Box::new(db_write_wait.clone()),
            Box::new(auth_attempts.clone()),
            Box::new(ratelimit_requests.clone()),
            Box::new(ratelimit_blocked.clone()),
            Box::new(api_tokens_active.clone()),
            Box::new(loki_dropped.clone()),
            Box::new(instances_created.clone()),
            Box::new(instances_closed.clone()),
            Box::new(rust_async_tasks.clone()),
        ] {
            registry.register(collector).map_err(metrics_error)?;
        }
        if include_system {
            registry
                .register(Box::new(system_cpu.clone()))
                .map_err(metrics_error)?;
            registry
                .register(Box::new(system_memory_usage.clone()))
                .map_err(metrics_error)?;
            registry
                .register(Box::new(system_memory_used.clone()))
                .map_err(metrics_error)?;
            registry
                .register(Box::new(system_memory_total.clone()))
                .map_err(metrics_error)?;
            registry
                .register(Box::new(system_disk_usage.clone()))
                .map_err(metrics_error)?;
            registry
                .register(Box::new(system_disk_used.clone()))
                .map_err(metrics_error)?;
            registry
                .register(Box::new(system_disk_total.clone()))
                .map_err(metrics_error)?;
        }
        let app_commit = option_env!("VERGEN_GIT_SHA_SHORT").unwrap_or("unknown");
        let build_date = option_env!("BUILD_DATE").unwrap_or("unknown");
        let rust_version = option_env!("RUSTC_VERSION").unwrap_or("unknown");
        app_info
            .with_label_values(&[
                env!("CARGO_PKG_VERSION"),
                app_commit,
                build_date,
                rust_version,
            ])
            .set(1.0);
        let started_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        let app_start = Gauge::new(
            format!("{prefix}_app_start_timestamp"),
            "Unix timestamp when the application started",
        )
        .map_err(metrics_error)?;
        app_start.set(started_at);
        registry
            .register(Box::new(app_start))
            .map_err(metrics_error)?;
        Ok(Self {
            registry,
            requests,
            duration,
            request_size,
            response_size,
            active,
            app_info,
            uptime,
            started_at: Instant::now(),
            include_system,
            data_dir: crate::config::Config::data_dir()
                .to_string_lossy()
                .into_owned(),
            #[cfg(target_os = "freebsd")]
            freebsd_cpu_ticks: std::sync::Mutex::new(None),
            system_cpu,
            system_memory_usage,
            system_memory_used,
            system_memory_total,
            system_disk_usage,
            system_disk_used,
            system_disk_total,
            db_queries,
            db_duration,
            db_connections_open,
            db_connections_in_use,
            db_errors,
            db_busy,
            db_write_wait,
            auth_attempts,
            ratelimit_requests,
            ratelimit_blocked,
            api_tokens_active,
            loki_dropped,
            instances_created,
            instances_closed,
            rust_async_tasks,
            include_runtime,
        })
    }

    pub fn request_started(&self) {
        self.active.inc();
    }

    pub fn record_database(
        &self,
        operation: &str,
        table: &str,
        elapsed: Duration,
        error: Option<&str>,
    ) {
        self.db_queries.with_label_values(&[operation, table]).inc();
        self.db_duration
            .with_label_values(&[operation, table])
            .observe(elapsed.as_secs_f64());
        if let Some(error_type) = error {
            self.db_errors
                .with_label_values(&[operation, error_type])
                .inc();
        }
    }

    pub fn record_sqlite_busy(&self) {
        self.db_busy.inc();
    }

    pub fn record_write_wait(&self, elapsed: Duration) {
        self.db_write_wait.observe(elapsed.as_secs_f64());
    }

    pub fn set_database_connections(&self, open: u64, in_use: u64) {
        self.db_connections_open.set(open as f64);
        self.db_connections_in_use.set(in_use as f64);
    }

    pub fn record_auth_attempt(&self, method: &str, success: bool) {
        self.auth_attempts
            .with_label_values(&[method, if success { "success" } else { "failed" }])
            .inc();
    }

    pub fn record_rate_limit(&self, limit: &str, allowed: bool) {
        if !matches!(limit, "global" | "per_ip" | "per_user" | "per_endpoint") {
            return;
        }
        self.ratelimit_requests
            .with_label_values(&[limit, if allowed { "allowed" } else { "limited" }])
            .inc();
        if !allowed {
            self.ratelimit_blocked.with_label_values(&[limit]).inc();
        }
    }

    pub fn set_active_api_tokens(&self, count: u64) {
        self.api_tokens_active.set(count as f64);
    }

    pub fn record_loki_drop(&self) {
        self.loki_dropped.inc();
    }

    pub fn record_instance_created(&self) {
        self.instances_created.inc();
    }

    pub fn record_instance_closed(&self) {
        self.instances_closed.inc();
    }

    pub fn request_finished(
        &self,
        method: &str,
        path: &str,
        status: u16,
        elapsed_seconds: f64,
        request_bytes: Option<f64>,
        response_bytes: Option<f64>,
    ) {
        self.active.dec();
        self.requests
            .with_label_values(&[method, path, &status.to_string()])
            .inc();
        self.duration
            .with_label_values(&[method, path])
            .observe(elapsed_seconds);
        if let Some(request_bytes) = request_bytes {
            self.request_size
                .with_label_values(&[method, path])
                .observe(request_bytes);
        }
        if let Some(response_bytes) = response_bytes {
            self.response_size
                .with_label_values(&[method, path])
                .observe(response_bytes);
        }
        self.uptime.set(self.started_at.elapsed().as_secs_f64());
        let _ = &self.app_info;
    }

    pub fn prometheus_text(&self) -> Result<String> {
        self.uptime.set(self.started_at.elapsed().as_secs_f64());
        if self.include_system {
            self.collect_system_metrics();
        }
        if self.include_runtime
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            self.rust_async_tasks
                .set(runtime.metrics().num_alive_tasks() as f64);
        }
        let mut bytes = Vec::new();
        TextEncoder::new()
            .encode(&self.registry.gather(), &mut bytes)
            .map_err(metrics_error)?;
        String::from_utf8(bytes)
            .map_err(|_| CastermError::Config("metrics output is not valid UTF-8".into()))
    }

    pub fn install_global(self: &Arc<Self>) {
        let _ = GLOBAL_METRICS.set(Arc::clone(self));
    }

    pub fn global_database_query(
        operation: &str,
        table: &str,
        elapsed: Duration,
        error: Option<&str>,
    ) {
        if let Some(metrics) = GLOBAL_METRICS.get() {
            metrics.record_database(operation, table, elapsed, error);
        }
    }

    pub fn global_write_wait(elapsed: Duration) {
        if let Some(metrics) = GLOBAL_METRICS.get() {
            metrics.record_write_wait(elapsed);
        }
    }

    pub fn global_sqlite_busy() {
        if let Some(metrics) = GLOBAL_METRICS.get() {
            metrics.record_sqlite_busy();
        }
    }

    pub fn global_database_connections(open: u64, in_use: u64) {
        if let Some(metrics) = GLOBAL_METRICS.get() {
            metrics.set_database_connections(open, in_use);
        }
    }

    pub fn global_rate_limit(limit: &str, allowed: bool) {
        if let Some(metrics) = GLOBAL_METRICS.get() {
            metrics.record_rate_limit(limit, allowed);
        }
    }

    pub fn global_loki_drop() {
        if let Some(metrics) = GLOBAL_METRICS.get() {
            metrics.record_loki_drop();
        }
    }

    pub fn global_instance_created() {
        if let Some(metrics) = GLOBAL_METRICS.get() {
            metrics.record_instance_created();
        }
    }

    pub fn global_instance_closed() {
        if let Some(metrics) = GLOBAL_METRICS.get() {
            metrics.record_instance_closed();
        }
    }

    #[cfg(not(target_os = "freebsd"))]
    fn collect_system_metrics(&self) {
        let Ok(mut system) = System::new() else {
            return;
        };
        system.refresh_cpu_all();
        self.system_cpu.set(system.global_cpu_usage() as f64);
        system.refresh_memory();
        let used = system.used_memory() as f64;
        let total = system.total_memory() as f64;
        self.system_memory_used.set(used);
        self.system_memory_total.set(total);
        self.system_memory_usage.set(if total > 0.0 {
            used * 100.0 / total
        } else {
            0.0
        });

        let data_path = std::path::Path::new(&self.data_dir);
        let Ok(disks) = Disks::new_with_refreshed_list() else {
            return;
        };
        let disk = disks
            .iter()
            .filter(|disk| data_path.starts_with(disk.mount_point()))
            .max_by_key(|disk| disk.mount_point().components().count());
        if let Some(disk) = disk {
            let total = disk.total_space() as f64;
            let used = total - disk.available_space() as f64;
            self.system_disk_used
                .with_label_values(&[&self.data_dir])
                .set(used);
            self.system_disk_total
                .with_label_values(&[&self.data_dir])
                .set(total);
            self.system_disk_usage
                .with_label_values(&[&self.data_dir])
                .set(if total > 0.0 {
                    used * 100.0 / total
                } else {
                    0.0
                });
        }
    }

    #[cfg(target_os = "freebsd")]
    fn collect_system_metrics(&self) {
        if let Ok(ticks) =
            freebsd_sysctl::<[libc::c_long; libc::CPUSTATES as usize]>(c"kern.cp_time")
        {
            let ticks = ticks.map(|tick| tick.max(0) as u64);
            if let Ok(mut previous) = self.freebsd_cpu_ticks.lock()
                && let Some(previous) = previous.replace(ticks)
                && let Some(usage) = cpu_usage_percent(previous, ticks)
            {
                self.system_cpu.set(usage);
            }
        }

        let page_size = unsafe { libc::getpagesize() }.max(0) as u64;
        if let (Ok(total_pages), Ok(free_pages)) = (
            freebsd_sysctl::<libc::c_ulong>(c"vm.stats.vm.v_page_count"),
            freebsd_sysctl::<libc::c_ulong>(c"vm.stats.vm.v_free_count"),
        ) && let Some((used, total)) = memory_usage_bytes(total_pages, free_pages, page_size)
        {
            self.system_memory_used.set(used as f64);
            self.system_memory_total.set(total as f64);
            self.system_memory_usage
                .set(100.0 * used as f64 / total as f64);
        }

        let Ok(path) = std::ffi::CString::new(self.data_dir.as_bytes()) else {
            return;
        };
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
        if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
            return;
        }
        let stats = unsafe { stats.assume_init() };
        let block_size = if stats.f_frsize > 0 {
            stats.f_frsize
        } else {
            stats.f_bsize
        };
        let total = stats.f_blocks.saturating_mul(block_size);
        let available = stats.f_bavail.saturating_mul(block_size);
        let used = total.saturating_sub(available);
        self.system_disk_used
            .with_label_values(&[&self.data_dir])
            .set(used as f64);
        self.system_disk_total
            .with_label_values(&[&self.data_dir])
            .set(total as f64);
        self.system_disk_usage
            .with_label_values(&[&self.data_dir])
            .set(if total > 0 {
                used as f64 * 100.0 / total as f64
            } else {
                0.0
            });
    }
}

#[cfg(target_os = "freebsd")]
pub(super) fn freebsd_sysctl<T: Copy>(name: &std::ffi::CStr) -> std::io::Result<T> {
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    let mut length = std::mem::size_of::<T>();
    let result = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null(),
            0,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if length != std::mem::size_of::<T>() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "FreeBSD sysctl returned an unexpected value size",
        ));
    }
    Ok(unsafe { value.assume_init() })
}

#[cfg(any(target_os = "freebsd", test))]
fn cpu_usage_percent(previous: [u64; 5], current: [u64; 5]) -> Option<f64> {
    let deltas =
        std::array::from_fn::<_, 5, _>(|index| current[index].saturating_sub(previous[index]));
    let total = deltas.iter().copied().sum::<u64>();
    (total > 0).then(|| {
        let idle = deltas[4];
        (total.saturating_sub(idle)) as f64 * 100.0 / total as f64
    })
}

#[cfg(any(target_os = "freebsd", test))]
fn memory_usage_bytes(total_pages: u64, free_pages: u64, page_size: u64) -> Option<(u64, u64)> {
    let total = total_pages.checked_mul(page_size)?;
    (total > 0).then(|| {
        let free = free_pages.saturating_mul(page_size).min(total);
        (total - free, total)
    })
}

pub fn metric_method(method: &str) -> &str {
    match method {
        "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "OPTIONS" | "HEAD" => method,
        _ => "OTHER",
    }
}

pub fn normalize_path(path: &str) -> String {
    let segments = path.split('/').collect::<Vec<_>>();
    if segments.len() == 3 && matches!(segments[1], "terminal" | "instances") {
        return format!("/{}/:id", segments[1]);
    }
    if segments.len() == 4 && segments[1] == "instances" && segments[3] == "close" {
        return "/instances/:id/close".to_owned();
    }
    if segments.len() == 5 && segments[1] == "api" && segments[3] == "instances" {
        return "/api/:version/instances/:id".to_owned();
    }
    path.to_owned()
}

fn histogram(
    prefix: &str,
    suffix: &str,
    description: &str,
    buckets: Vec<f64>,
    labels: &[&str],
) -> Result<HistogramVec> {
    HistogramVec::new(
        HistogramOpts::new(format!("{prefix}_{suffix}"), description).buckets(buckets),
        labels,
    )
    .map_err(metrics_error)
}

fn metric_prefix(name: &str) -> String {
    let mut prefix = String::new();
    let mut previous_separator = false;
    for character in name.to_ascii_lowercase().chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            prefix.push(character);
            previous_separator = false;
        } else if !previous_separator && !prefix.is_empty() {
            prefix.push('_');
            previous_separator = true;
        }
    }
    prefix.trim_end_matches('_').to_owned()
}

fn metrics_error(error: impl std::fmt::Display) -> CastermError {
    CastermError::Config(format!("cannot initialize metrics registry: {error}"))
}

fn validate_buckets(buckets: &[f64], key: &str) -> Result<()> {
    if buckets.is_empty()
        || buckets
            .iter()
            .any(|bucket| !bucket.is_finite() || *bucket <= 0.0)
        || buckets.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err(CastermError::Config(format!(
            "{key} must contain positive, strictly increasing finite values"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::settings::MetricsSection;

    fn test_metrics() -> MetricsRuntime {
        let config = MetricsSection {
            include_system: false,
            include_runtime: false,
            ..MetricsSection::default()
        };
        MetricsRuntime::new(&config).expect("valid default metrics")
    }

    #[test]
    fn metric_methods_and_paths_use_bounded_cardinality_labels() {
        for method in ["GET", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "HEAD"] {
            assert_eq!(metric_method(method), method);
        }
        assert_eq!(metric_method("CONNECT"), "OTHER");
        assert_eq!(metric_method("get"), "OTHER");

        assert_eq!(normalize_path("/terminal/abc"), "/terminal/:id");
        assert_eq!(normalize_path("/instances/abc"), "/instances/:id");
        assert_eq!(
            normalize_path("/instances/abc/close"),
            "/instances/:id/close"
        );
        assert_eq!(
            normalize_path("/api/v1/instances/abc"),
            "/api/:version/instances/:id"
        );
        assert_eq!(normalize_path("/api/v1/health"), "/api/v1/health");
    }

    #[test]
    fn metrics_reject_empty_nonpositive_nonfinite_and_unsorted_buckets() {
        for buckets in [
            Vec::new(),
            vec![0.0],
            vec![-1.0],
            vec![f64::NAN],
            vec![f64::INFINITY],
            vec![1.0, 1.0],
            vec![2.0, 1.0],
        ] {
            assert!(validate_buckets(&buckets, "metrics.test").is_err());
        }
        assert!(validate_buckets(&[0.1, 1.0, 10.0], "metrics.test").is_ok());

        let invalid_duration = MetricsSection {
            duration_buckets: vec![1.0, 0.5],
            ..MetricsSection::default()
        };
        assert!(MetricsRuntime::new(&invalid_duration).is_err());
        let invalid_size = MetricsSection {
            size_buckets: Vec::new(),
            ..MetricsSection::default()
        };
        assert!(MetricsRuntime::new(&invalid_size).is_err());
    }

    #[test]
    fn freebsd_system_metric_calculations_are_bounded() {
        assert_eq!(
            cpu_usage_percent([100, 100, 100, 100, 100], [110, 110, 120, 100, 160]),
            Some(40.0)
        );
        assert_eq!(cpu_usage_percent([1, 2, 3, 4, 5], [1, 2, 3, 4, 5]), None);
        assert_eq!(cpu_usage_percent([0; 5], [1, 1, 1, 1, 0]), Some(100.0));
        assert_eq!(memory_usage_bytes(100, 25, 4096), Some((307_200, 409_600)));
        assert_eq!(memory_usage_bytes(100, 150, 4096), Some((0, 409_600)));
        assert_eq!(memory_usage_bytes(0, 0, 4096), None);
        assert_eq!(memory_usage_bytes(u64::MAX, 0, 2), None);
    }

    #[test]
    fn request_and_database_recording_export_counters_histograms_and_gauges() {
        let metrics = test_metrics();
        metrics.request_started();
        metrics.record_database("select", "users", Duration::from_millis(12), Some("busy"));
        metrics.record_database("insert", "sessions", Duration::from_millis(4), None);
        metrics.record_sqlite_busy();
        metrics.record_write_wait(Duration::from_millis(3));
        metrics.set_database_connections(7, 2);
        metrics.record_auth_attempt("token", true);
        metrics.record_auth_attempt("token", false);
        metrics.record_rate_limit("per_user", true);
        metrics.record_rate_limit("per_user", false);
        metrics.record_rate_limit("unrecognized", false);
        metrics.set_active_api_tokens(5);
        metrics.record_loki_drop();
        metrics.record_instance_created();
        metrics.record_instance_closed();
        metrics.request_finished("GET", "/instances/:id", 503, 0.025, Some(32.0), Some(128.0));

        let text = metrics.prometheus_text().expect("Prometheus text");
        for expected in [
            "casterm_http_requests_total{method=\"GET\",path=\"/instances/:id\",status=\"503\"} 1",
            "casterm_db_queries_total{operation=\"select\",table=\"users\"} 1",
            "casterm_db_errors_total{error_type=\"busy\",operation=\"select\"} 1",
            "casterm_db_busy_total 1",
            "casterm_db_connections_open 7",
            "casterm_db_connections_in_use 2",
            "casterm_auth_attempts_total{method=\"token\",status=\"success\"} 1",
            "casterm_auth_attempts_total{method=\"token\",status=\"failed\"} 1",
            "casterm_ratelimit_requests_total{limit=\"per_user\",status=\"allowed\"} 1",
            "casterm_ratelimit_requests_total{limit=\"per_user\",status=\"limited\"} 1",
            "casterm_ratelimit_blocked_total{limit=\"per_user\"} 1",
            "casterm_api_tokens_active 5",
            "casterm_loki_dropped_events_total 1",
            "casterm_instances_created_total 1",
            "casterm_instances_closed_total 1",
        ] {
            assert!(
                text.contains(expected),
                "missing {expected:?} in metrics:\n{text}"
            );
        }
        assert!(!text.contains("limit=\"unrecognized\""));
    }

    #[test]
    fn optional_sizes_system_metrics_and_runtime_collection_follow_settings() {
        let metrics = test_metrics();
        metrics.request_started();
        metrics.request_finished("POST", "/api/v1", 204, 0.0, None, None);
        let text = metrics.prometheus_text().expect("Prometheus text");
        assert!(!text.contains("http_request_size_bytes_bucket"));
        assert!(!text.contains("http_response_size_bytes_bucket"));
        assert!(!text.contains("system_cpu_usage_percent"));

        let config = MetricsSection {
            include_system: true,
            include_runtime: true,
            ..MetricsSection::default()
        };
        let system_metrics = MetricsRuntime::new(&config).expect("valid system metrics");
        let text = system_metrics
            .prometheus_text()
            .expect("system and runtime metrics");
        assert!(text.contains("casterm_system_cpu_usage_percent"));
        assert!(text.contains("casterm_system_memory_total_bytes"));
        assert!(text.contains("casterm_app_uptime_seconds"));
        assert!(text.contains("casterm_rust_async_tasks"));
    }

    #[tokio::test]
    async fn runtime_metrics_sample_live_tokio_tasks() {
        let config = MetricsSection {
            include_system: false,
            include_runtime: true,
            ..MetricsSection::default()
        };
        let metrics = MetricsRuntime::new(&config).expect("valid runtime metrics");
        let pending = tokio::spawn(std::future::pending::<()>());
        tokio::task::yield_now().await;

        let text = metrics.prometheus_text().expect("Prometheus text");
        let sample = text
            .lines()
            .find(|line| line.starts_with("casterm_rust_async_tasks "))
            .expect("runtime task metric");
        let task_count = sample
            .split_whitespace()
            .last()
            .and_then(|value| value.parse::<usize>().ok())
            .expect("numeric task count");
        assert!(task_count >= 1, "expected a live Tokio task: {sample}");
        pending.abort();
    }

    #[test]
    fn metric_names_and_configuration_errors_are_normalized() {
        assert_eq!(metric_prefix("CASTERM-server.api"), "casterm_server_api");
        assert_eq!(metric_prefix("---").as_str(), "");
        let error = metrics_error("bad registry").to_string();
        assert!(error.contains("cannot initialize metrics registry"));
        assert!(error.contains("bad registry"));
        let histogram = histogram("test", "duration", "duration", vec![0.1, 1.0], &["kind"])
            .expect("valid histogram");
        histogram.with_label_values(&["ok"]).observe(0.5);
    }

    #[test]
    fn global_recorders_and_database_timer_forward_to_the_installed_runtime() {
        let metrics = Arc::clone(GLOBAL_METRICS.get_or_init(|| Arc::new(test_metrics())));
        MetricsRuntime::global_database_query(
            "global_select",
            "global_users",
            Duration::from_millis(2),
            Some("global_error"),
        );
        MetricsRuntime::global_write_wait(Duration::from_millis(1));
        MetricsRuntime::global_sqlite_busy();
        MetricsRuntime::global_database_connections(4, 1);
        MetricsRuntime::global_rate_limit("per_endpoint", false);
        MetricsRuntime::global_rate_limit("unknown", false);
        MetricsRuntime::global_loki_drop();
        MetricsRuntime::global_instance_created();
        MetricsRuntime::global_instance_closed();
        drop(DatabaseTimer::new("timer_select", "timer_users"));

        let text = metrics.prometheus_text().expect("Prometheus text");
        for expected in [
            "casterm_db_queries_total{operation=\"global_select\",table=\"global_users\"} 1",
            "casterm_db_queries_total{operation=\"timer_select\",table=\"timer_users\"} 1",
            "casterm_db_errors_total{error_type=\"global_error\",operation=\"global_select\"} 1",
            "casterm_db_busy_total 1",
            "casterm_db_connections_open 4",
            "casterm_db_connections_in_use 1",
            "casterm_ratelimit_blocked_total{limit=\"per_endpoint\"} 1",
            "casterm_instances_created_total 1",
            "casterm_instances_closed_total 1",
        ] {
            assert!(
                text.contains(expected),
                "missing {expected:?} in metrics:\n{text}"
            );
        }
        for metric in [
            "casterm_db_write_wait_seconds_count",
            "casterm_loki_dropped_events_total",
        ] {
            let sample = text
                .lines()
                .find(|line| line.starts_with(metric))
                .unwrap_or_else(|| panic!("missing {metric} in metrics:\n{text}"));
            let value = sample
                .split_whitespace()
                .last()
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or_else(|| panic!("invalid {metric} sample: {sample}"));
            assert!(value >= 1.0, "expected {metric} to be recorded: {sample}");
        }
        assert!(!text.contains("limit=\"unknown\""));
    }
}
