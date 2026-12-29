use axum::http::{HeaderMap, header::HOST};
use publicsuffix::{List, Psl, Type};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    str::FromStr,
    sync::{Arc, Mutex, OnceLock, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

static PUBLIC_SUFFIX_DATA: &[u8] = include_bytes!("public_suffix_list.dat");
static DEV_ONLY_TLDS: &[&str] = &[
    "localhost",
    "test",
    "example",
    "invalid",
    "local",
    "lan",
    "internal",
    "home",
    "localdomain",
    "home.arpa",
    "intranet",
    "corp",
    "private",
];
type OriginSample = (u64, Option<String>);

fn public_suffix_list() -> &'static List {
    static LIST: OnceLock<List> = OnceLock::new();
    LIST.get_or_init(|| {
        List::from_bytes(PUBLIC_SUFFIX_DATA).expect("embedded public suffix list is valid")
    })
}

#[derive(Clone, Debug)]
pub struct UrlResolver {
    domains: Vec<String>,
    trusted: Vec<String>,
    listen: SocketAddr,
    baseurl: String,
    system_host: Option<String>,
    environment_host: Option<String>,
    development: bool,
    learning: bool,
    log_changes: bool,
    live_reload: bool,
    min_samples: u32,
    sample_window: u64,
    samples: Arc<Mutex<HashMap<String, Vec<OriginSample>>>>,
    learned: Arc<RwLock<HashMap<String, Option<String>>>>,
    learned_scheme: Arc<RwLock<Option<String>>>,
    sample_counts: Arc<RwLock<HashMap<String, usize>>>,
}

impl UrlResolver {
    pub fn baseurl(&self) -> &str {
        &self.baseurl
    }

    pub fn request_baseurl(&self, headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
        let trusted_peer = peer.is_some_and(|peer| self.is_trusted_proxy(peer.ip()));
        forwarded_prefix(headers, trusted_peer).unwrap_or_else(|| self.baseurl.clone())
    }

    pub fn new(
        listen: SocketAddr,
        trusted: Vec<String>,
        detection: &super::settings::UrlDetectionSection,
        baseurl: String,
    ) -> Self {
        let development = matches!(
            std::env::var("MODE")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "development" | "dev" | "devel"
        );
        let system_host =
            validate_hostname_source(system_hostname(), "system hostname", development);
        let environment_host = validate_hostname_source(env_hostname(), "HOSTNAME", development);
        let mut domains = Vec::new();
        for entry in std::env::var("DOMAIN").unwrap_or_default().split(',') {
            let Some(host) = normalize_domain_entry(entry) else {
                if !entry.trim().is_empty() {
                    tracing::warn!("ignoring invalid DOMAIN entry");
                }
                continue;
            };
            if !is_valid_host(&host, development) {
                tracing::warn!(host = %host, "ignoring invalid DOMAIN host");
                continue;
            }
            if entry.trim() != host {
                tracing::info!(host = %host, "normalized DOMAIN entry");
            }
            if !domains.contains(&host) {
                domains.push(host);
            }
        }
        Self {
            domains,
            trusted,
            listen,
            baseurl: normalize_baseurl(&baseurl).unwrap_or_else(|| "/".into()),
            system_host,
            environment_host,
            development,
            learning: detection.learning,
            log_changes: detection.log_changes,
            live_reload: detection.live_reload,
            min_samples: detection.min_samples.max(1),
            sample_window: parse_duration(&detection.sample_window).unwrap_or(300),
            samples: Arc::default(),
            learned: Arc::default(),
            learned_scheme: Arc::default(),
            sample_counts: Arc::default(),
        }
    }

    pub fn build_url(&self, headers: &HeaderMap, peer: Option<SocketAddr>, path: &str) -> String {
        self.build_absolute_url(headers, peer, path)
            .unwrap_or_else(|| path.to_owned())
    }

    pub fn build_absolute_url(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
        path: &str,
    ) -> Option<String> {
        self.resolve_absolute_url(headers, peer, path, None)
    }

    pub fn build_protocol_url(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
        path: &str,
    ) -> Option<String> {
        self.resolve_absolute_url(headers, peer, path, Some("/"))
    }

    fn resolve_absolute_url(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
        path: &str,
        explicit_prefix: Option<&str>,
    ) -> Option<String> {
        let (host, host_port) = self.resolve_host(headers, peer)?;
        let trusted_peer = peer.is_some_and(|peer| self.is_trusted_proxy(peer.ip()));
        let scheme = if trusted_peer {
            forwarded_scheme(headers)
                .or_else(|| self.scheme_for_host(&host))
                .unwrap_or_else(|| "http".into())
        } else {
            "http".into()
        };
        let port = if trusted_peer {
            ["x-forwarded-port", "x-real-port"]
                .iter()
                .find_map(|name| {
                    headers
                        .get(*name)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.parse::<u16>().ok())
                        .filter(|port| *port != 0)
                })
                .or(host_port)
        } else {
            host_port
        }
        .or(Some(self.listen.port()));
        let default_port = if scheme == "https" { 443 } else { 80 };
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host
        };
        let authority = match port.filter(|port| *port != default_port) {
            Some(port) => format!("{host}:{port}"),
            None => host,
        };
        let prefix = explicit_prefix
            .map(str::to_owned)
            .unwrap_or_else(|| self.request_baseurl(headers, peer));
        Some(format!(
            "{scheme}://{authority}{}{}",
            join_prefix(&prefix, path),
            ""
        ))
    }

    fn scheme_for_host(&self, host: &str) -> Option<String> {
        self.learned.read().ok()?.get(host).cloned().flatten()
    }

    pub fn build_startup_url(&self, path: &str) -> Option<String> {
        let host = self
            .domains
            .iter()
            .find(|host| host.as_str() != "localhost")
            .cloned()
            .or_else(|| self.system_host.clone())
            .or_else(|| self.environment_host.clone())
            .or_else(|| {
                public_ip_addresses()
                    .into_iter()
                    .next()
                    .map(|ip| ip.to_string())
            })?;
        let scheme = self
            .learned_scheme
            .read()
            .ok()
            .and_then(|scheme| scheme.clone())
            .unwrap_or_else(|| "http".into());
        let default_port = if scheme == "https" { 443 } else { 80 };
        let authority = if self.listen.port() == default_port {
            host
        } else {
            format!("{host}:{}", self.listen.port())
        };
        Some(format!(
            "{scheme}://{authority}{}",
            join_prefix(&self.baseurl, path)
        ))
    }

    pub fn resolved_fqdn(&self, headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<String> {
        self.resolve_host(headers, peer).map(|(host, _)| host)
    }

    pub fn is_own_origin(&self, origin: &str) -> bool {
        let Ok(origin) = url::Url::parse(origin) else {
            return false;
        };
        let Some(host) = origin.host_str().map(str::to_ascii_lowercase) else {
            return false;
        };
        let scheme = origin.scheme().to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https") {
            return false;
        }
        if origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || !origin.username().is_empty()
            || origin.password().is_some()
        {
            return false;
        }
        let port = origin
            .port()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        let allowed_port = port == self.listen.port()
            || (scheme == "http" && port == 80)
            || (scheme == "https" && port == 443);
        if !allowed_port {
            return false;
        }
        if host == "localhost" || IpAddr::from_str(&host).is_ok_and(|ip| ip.is_loopback()) {
            return true;
        }
        if let Some(learned_scheme) = self
            .learned
            .read()
            .ok()
            .and_then(|learned| learned.get(&host).cloned())
        {
            return learned_scheme.unwrap_or_else(|| self.listener_scheme().to_owned()) == scheme;
        }
        let host_is_own = self.domains.iter().any(|domain| domain == &host)
            || self.get_wildcard_domain().is_some_and(|wildcard| {
                wildcard
                    .strip_prefix("*.")
                    .is_some_and(|base| is_strict_subdomain(&host, base))
            })
            || (self.domains.is_empty()
                && (self.system_host.as_deref() == Some(host.as_str())
                    || self.environment_host.as_deref() == Some(host.as_str())
                    || interface_addresses()
                        .iter()
                        .any(|address| address.to_string() == host)));
        host_is_own && (port != self.listen.port() || scheme == self.listener_scheme())
    }

    fn listener_scheme(&self) -> &'static str {
        if self.listen.port() == 443 {
            "https"
        } else {
            "http"
        }
    }

    pub fn observe_trusted_proxy(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
    ) -> Option<(String, Option<String>)> {
        if !self.learning || !peer.is_some_and(|peer| self.is_trusted_proxy(peer.ip())) {
            return None;
        }
        if self.domains.len() >= 2 {
            return None;
        }
        let host = ["x-forwarded-host", "x-real-host", "x-original-host"]
            .iter()
            .find_map(|name| headers.get(*name).and_then(|value| value.to_str().ok()))
            .and_then(parse_host_port)
            .map(|(host, _)| host)
            .filter(|host| is_valid_host(host, self.development))?;
        if self.domains.len() == 1 && !is_strict_subdomain(&host, &self.domains[0]) {
            return None;
        }
        let now = unix_now();
        let samples = self.samples.clone();
        let mut samples = samples.lock().ok()?;
        let entries = samples.entry(host.clone()).or_default();
        entries.retain(|(observed, _)| now.saturating_sub(*observed) <= self.sample_window);
        entries.push((now, forwarded_scheme(headers)));
        if entries.len() < self.min_samples as usize {
            return None;
        }
        let scheme = entries.iter().rev().find_map(|(_, scheme)| scheme.clone());
        let previous_scheme = self
            .learned
            .read()
            .ok()
            .and_then(|learned| learned.get(&host).cloned());
        let changed = previous_scheme.as_ref() != Some(&scheme);
        if self.live_reload
            && let Ok(mut learned) = self.learned.write()
        {
            learned.insert(host.clone(), scheme.clone());
        }
        if let Ok(mut counts) = self.sample_counts.write() {
            counts.insert(host.clone(), entries.len());
        }
        if self.live_reload
            && let Some(scheme) = &scheme
            && let Ok(mut latest) = self.learned_scheme.write()
        {
            latest.replace(scheme.clone());
        }
        if changed && self.log_changes {
            tracing::info!(host = %host, scheme = ?scheme, "trusted proxy origin detected");
        }
        changed.then_some((host, scheme))
    }

    pub fn seed_learned(&self, host: String, scheme: Option<String>) {
        if is_valid_host(&host, self.development)
            && let Ok(mut learned) = self.learned.write()
        {
            learned.insert(host.clone(), scheme.clone());
            if let Ok(mut counts) = self.sample_counts.write() {
                counts.insert(host.to_owned(), self.min_samples as usize);
            }
            if let Some(scheme) = scheme
                && let Ok(mut latest) = self.learned_scheme.write()
                && latest.is_none()
            {
                latest.replace(scheme);
            }
        }
    }

    pub fn get_base_domain(&self) -> Option<String> {
        if let Some(host) = self.domains.first() {
            return Some(host.clone());
        }
        let counts = self.sample_counts.read().ok()?;
        counts
            .iter()
            .filter_map(|(host, count)| base_domain(host).map(|base| (base, *count, host)))
            .max_by_key(|(_, count, host)| (*count, !host.starts_with("www.")))
            .map(|(base, _, _)| base)
    }

    pub fn get_wildcard_domain(&self) -> Option<String> {
        let mut hosts = self.domains.clone();
        if let Ok(learned) = self.learned.read() {
            hosts.extend(learned.keys().cloned());
        }
        let mut groups: HashMap<String, Vec<String>> = HashMap::new();
        for host in hosts {
            if let Some(base) = base_domain(&host) {
                groups.entry(base).or_default().push(host);
            }
        }
        let preferred_base = self.get_base_domain().and_then(|host| base_domain(&host));
        groups
            .into_iter()
            .filter(|(base, hosts)| {
                hosts.len() >= 2 && hosts.iter().any(|host| is_strict_subdomain(host, base))
            })
            .max_by_key(|(base, hosts)| (Some(base) == preferred_base.as_ref(), hosts.len()))
            .map(|(base, _)| format!("*.{base}"))
    }

    fn resolve_host(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
    ) -> Option<(String, Option<u16>)> {
        let trusted_peer = peer.is_some_and(|peer| self.is_trusted_proxy(peer.ip()));
        let forwarded_host = if trusted_peer {
            ["x-forwarded-host", "x-real-host", "x-original-host"]
                .iter()
                .find_map(|name| headers.get(*name).and_then(|value| value.to_str().ok()))
                .and_then(parse_host_port)
                .filter(|(host, _)| is_valid_host(host, self.development))
        } else {
            None
        };
        let own_host = headers
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_host_port)
            .filter(|(host, _)| {
                is_valid_host(host, self.development)
                    && host != "localhost"
                    && (self.domains.iter().any(|domain| domain == host)
                        || (self.domains.is_empty()
                            && self.system_host.as_deref() == Some(host.as_str())
                            && host != "localhost")
                        || (self.domains.is_empty()
                            && self.environment_host.as_deref() == Some(host.as_str()))
                        || self
                            .learned
                            .read()
                            .is_ok_and(|learned| learned.contains_key(host))
                        || self.get_wildcard_domain().is_some_and(|wildcard| {
                            wildcard
                                .strip_prefix("*.")
                                .is_some_and(|base| is_strict_subdomain(host, base))
                        }))
            });
        let fallback_domain = self
            .domains
            .iter()
            .find(|host| host.as_str() != "localhost")
            .cloned()
            .or_else(|| self.system_host.clone())
            .or_else(|| self.environment_host.clone())
            .or_else(|| {
                public_ip_addresses()
                    .into_iter()
                    .next()
                    .map(|ip| ip.to_string())
            });
        forwarded_host
            .or(own_host)
            .or_else(|| fallback_domain.map(|host| (host, None)))
    }

    fn is_trusted_proxy(&self, peer: IpAddr) -> bool {
        is_always_trusted(peer, self.listen.ip())
            || self
                .trusted
                .iter()
                .any(|network| network_contains(network, peer))
    }
}

fn forwarded_scheme(headers: &HeaderMap) -> Option<String> {
    for name in ["x-forwarded-proto", "x-forwarded-ssl", "x-url-scheme"] {
        if let Some(value) = headers.get(name).and_then(|value| value.to_str().ok()) {
            let value = value.trim().to_ascii_lowercase();
            match (name, value.as_str()) {
                ("x-forwarded-proto" | "x-url-scheme", "https" | "http") => {
                    return Some(value);
                }
                ("x-forwarded-ssl", "on") => return Some("https".into()),
                ("x-forwarded-ssl", "off") => return Some("http".into()),
                _ => {}
            }
        }
    }
    headers
        .get("front-end-https")
        .and_then(|value| value.to_str().ok())
        .map(str::to_ascii_lowercase)
        .and_then(|value| match value.as_str() {
            "on" | "1" | "true" => Some("https".into()),
            "off" | "0" | "false" => Some("http".into()),
            _ => None,
        })
}

fn parse_host_port(raw: &str) -> Option<(String, Option<u16>)> {
    let raw = raw.trim();
    if raw.is_empty() || raw.bytes().any(|byte| !byte.is_ascii_graphic()) {
        return None;
    }
    if let Some(rest) = raw.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let host = IpAddr::from_str(host).ok()?;
        let port = tail
            .strip_prefix(':')
            .map(str::parse::<u16>)
            .transpose()
            .ok()?;
        return Some((host.to_string(), port));
    }
    let (host, port) = match raw.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (host, Some(port.parse::<u16>().ok()?)),
        _ => (raw, None),
    };
    Some((host.trim_end_matches('.').to_ascii_lowercase(), port))
}

fn normalize_domain_entry(raw: &str) -> Option<String> {
    let mut value = raw.trim().to_ascii_lowercase();
    if value.starts_with("http://") {
        value.drain(..7);
    } else if value.starts_with("https://") {
        value.drain(..8);
    } else if value.contains("://") {
        return None;
    }
    let value = value.split(['/', '?', '#']).next()?.trim_end_matches('.');
    let (host, _) = parse_host_port(value)?;
    Some(host)
}

fn is_valid_host(host: &str, development: bool) -> bool {
    if host.is_empty()
        || host
            .contains(|character: char| character.is_whitespace() || ":/\\?#@".contains(character))
        || IpAddr::from_str(host).is_ok()
    {
        return false;
    }
    let host = host.to_ascii_lowercase();
    if host.len() > 253
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return false;
    }
    if host == "localhost" {
        return development;
    }
    if development && host == "casterm" {
        return true;
    }
    if !host.contains('.') {
        return false;
    }
    let Some(suffix) = public_suffix_list().suffix(host.as_bytes()) else {
        return false;
    };
    let suffix_text = std::str::from_utf8(suffix.as_bytes()).unwrap_or_default();
    if DEV_ONLY_TLDS.contains(&suffix_text) {
        return development && public_suffix_list().domain(host.as_bytes()).is_some();
    }
    (development || suffix.typ() == Some(Type::Icann))
        && public_suffix_list().domain(host.as_bytes()).is_some()
}

fn base_domain(host: &str) -> Option<String> {
    let domain = public_suffix_list().domain(host.as_bytes())?;
    std::str::from_utf8(domain.as_bytes())
        .ok()
        .map(str::to_ascii_lowercase)
}

fn system_hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let mut buffer = [0u8; 256];
        // gethostname writes at most the supplied buffer length.
        let result = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        if result == 0 {
            let length = buffer
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(buffer.len());
            return std::str::from_utf8(&buffer[..length])
                .ok()
                .and_then(normalize_domain_entry);
        }
    }
    None
}

fn env_hostname() -> Option<String> {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|value| !value.is_empty())
        .and_then(|value| normalize_domain_entry(&value))
}

fn validate_hostname_source(
    hostname: Option<String>,
    source: &str,
    development: bool,
) -> Option<String> {
    let hostname = hostname?;
    if is_valid_host(&hostname, development) {
        Some(hostname)
    } else {
        tracing::warn!(source, "ignoring invalid hostname source");
        None
    }
}

fn normalize_baseurl(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value == "/" {
        return Some("/".into());
    }
    let path = value.trim_matches('/');
    if path.is_empty()
        || path.split('/').any(|segment| {
            segment.is_empty()
                || !segment.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte)
                })
        })
    {
        return None;
    }
    Some(format!("/{path}"))
}

fn forwarded_prefix(headers: &HeaderMap, trusted: bool) -> Option<String> {
    if !trusted {
        return None;
    }
    ["x-forwarded-prefix", "x-forwarded-path", "x-script-name"]
        .iter()
        .find_map(|name| headers.get(*name).and_then(|value| value.to_str().ok()))
        .and_then(normalize_baseurl)
}

fn join_prefix(prefix: &str, path: &str) -> String {
    let prefix = if prefix == "/" {
        ""
    } else {
        prefix.trim_end_matches('/')
    };
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    format!("{prefix}{path}")
}

fn is_always_trusted(peer: IpAddr, listen: IpAddr) -> bool {
    let peer = peer.to_canonical();
    match peer {
        IpAddr::V4(address) => {
            address.is_loopback()
                || address.is_private()
                || address.is_link_local()
                || same_ipv4_subnet(address, listen)
        }
        IpAddr::V6(address) => {
            address.is_loopback()
                || address.is_unique_local()
                || address.is_unicast_link_local()
                || same_ipv6_subnet(address, listen)
        }
    }
}

fn same_ipv4_subnet(peer: std::net::Ipv4Addr, listen: IpAddr) -> bool {
    let IpAddr::V4(listen) = listen else {
        return false;
    };
    u32::from(peer) >> 8 == u32::from(listen) >> 8
}

fn same_ipv6_subnet(peer: std::net::Ipv6Addr, listen: IpAddr) -> bool {
    let IpAddr::V6(listen) = listen else {
        return false;
    };
    peer.segments()[..4] == listen.segments()[..4]
}

fn network_contains(network: &str, peer: IpAddr) -> bool {
    let (address, prefix) = network.split_once('/').unwrap_or((network, ""));
    let Ok(address) = address.parse::<IpAddr>() else {
        return false;
    };
    let peer = peer.to_canonical();
    match (address, peer) {
        (IpAddr::V4(network), IpAddr::V4(peer)) => {
            let bits = prefix.parse::<u8>().unwrap_or(32).min(32);
            let mask = if bits == 0 {
                0
            } else {
                u32::MAX << (32 - bits)
            };
            u32::from(network) & mask == u32::from(peer) & mask
        }
        (IpAddr::V6(network), IpAddr::V6(peer)) => {
            let bits = prefix.parse::<u8>().unwrap_or(128).min(128);
            let mask = if bits == 0 {
                0
            } else {
                u128::MAX << (128 - bits)
            };
            u128::from(network) & mask == u128::from(peer) & mask
        }
        _ => false,
    }
}

fn parse_duration(value: &str) -> Option<u64> {
    let value = value.trim();
    let (number, multiplier) = if let Some(number) = value.strip_suffix('m') {
        (number, 60)
    } else if let Some(number) = value.strip_suffix('h') {
        (number, 3_600)
    } else if let Some(number) = value.strip_suffix('s') {
        (number, 1)
    } else {
        (value, 1)
    };
    number.parse::<u64>().ok()?.checked_mul(multiplier)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

fn is_strict_subdomain(host: &str, base: &str) -> bool {
    host.strip_suffix(base)
        .is_some_and(|prefix| prefix.ends_with('.') && prefix.len() > 1)
}

#[cfg(unix)]
fn interface_addresses() -> Vec<IpAddr> {
    use std::ptr;
    let mut head = ptr::null_mut();
    let result = unsafe { libc::getifaddrs(&mut head) };
    if result != 0 || head.is_null() {
        return Vec::new();
    }
    let mut addresses = Vec::new();
    let mut current = head;
    while !current.is_null() {
        let entry = unsafe { &*current };
        if !entry.ifa_addr.is_null() {
            match unsafe { (*entry.ifa_addr).sa_family as i32 } {
                libc::AF_INET => {
                    let address = unsafe { &*(entry.ifa_addr.cast::<libc::sockaddr_in>()) };
                    let ip = IpAddr::V4(std::net::Ipv4Addr::from(u32::from_be(
                        address.sin_addr.s_addr,
                    )));
                    if !ip.is_unspecified() && !ip.is_multicast() {
                        addresses.push(ip);
                    }
                }
                libc::AF_INET6 => {
                    let address = unsafe { &*(entry.ifa_addr.cast::<libc::sockaddr_in6>()) };
                    let ip = IpAddr::V6(std::net::Ipv6Addr::from(address.sin6_addr.s6_addr));
                    if !ip.is_unspecified() && !ip.is_multicast() {
                        addresses.push(ip);
                    }
                }
                _ => {}
            }
        }
        current = entry.ifa_next;
    }
    unsafe { libc::freeifaddrs(head) };
    addresses.sort_by_key(|address| !address.is_ipv6());
    addresses
}

#[cfg(not(unix))]
fn interface_addresses() -> Vec<IpAddr> {
    Vec::new()
}

fn public_ip_addresses() -> Vec<IpAddr> {
    interface_addresses()
        .into_iter()
        .filter(|address| is_public_ip(*address))
        .collect()
}

fn is_public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            !address.is_unspecified()
                && !address.is_loopback()
                && !address.is_private()
                && !address.is_link_local()
                && !address.is_multicast()
                && address.octets()[0] != 0
        }
        IpAddr::V6(address) => {
            !address.is_unspecified()
                && !address.is_loopback()
                && !address.is_unique_local()
                && !address.is_unicast_link_local()
                && !address.is_multicast()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn resolver() -> UrlResolver {
        UrlResolver {
            domains: vec!["example.com".into()],
            trusted: vec!["203.0.113.0/24".into()],
            listen: SocketAddr::from(([10, 0, 0, 4], 8080)),
            baseurl: "/".into(),
            system_host: None,
            environment_host: None,
            development: false,
            learning: true,
            log_changes: true,
            live_reload: true,
            min_samples: 3,
            sample_window: 300,
            samples: Arc::default(),
            learned: Arc::default(),
            learned_scheme: Arc::default(),
            sample_counts: Arc::default(),
        }
    }

    #[test]
    fn untrusted_forwarding_headers_are_ignored_and_unknown_host_is_replaced() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-host", HeaderValue::from_static("evil.example"));
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        headers.insert(HOST, HeaderValue::from_static("attacker.invalid"));
        assert_eq!(
            resolver().build_url(
                &headers,
                Some(SocketAddr::from(([198, 51, 100, 9], 5000))),
                "/path"
            ),
            "http://example.com:8080/path"
        );
    }

    #[test]
    fn trusted_proxy_headers_resolve_request_scoped_url() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("tenant.example.com"),
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        headers.insert("x-forwarded-port", HeaderValue::from_static("443"));
        let resolver = resolver();
        assert_eq!(
            resolver.build_url(
                &headers,
                Some(SocketAddr::from(([203, 0, 113, 7], 5000))),
                "/.well-known/security.txt"
            ),
            "https://tenant.example.com/.well-known/security.txt"
        );
        assert_eq!(
            resolver.resolved_fqdn(&headers, Some(SocketAddr::from(([203, 0, 113, 7], 5000)))),
            Some("tenant.example.com".into())
        );
    }

    #[test]
    fn own_origin_check_does_not_trust_request_host_alone() {
        let resolver = resolver();
        assert!(resolver.is_own_origin("http://example.com:8080"));
        assert!(resolver.is_own_origin("https://example.com"));
        assert!(!resolver.is_own_origin("http://evil.example:8080"));
        assert!(!resolver.is_own_origin("http://example.com:443"));
        assert!(!resolver.is_own_origin("javascript://example.com"));
        assert!(!resolver.is_own_origin("http://example.com:9999"));
    }

    #[test]
    fn protocol_urls_remain_at_the_root_outside_application_baseurl() {
        let mut resolver = resolver();
        resolver.baseurl = "/configured".into();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("tenant.example.com"),
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        headers.insert("x-forwarded-port", HeaderValue::from_static("443"));
        let peer = Some(SocketAddr::from(([203, 0, 113, 7], 5000)));
        assert_eq!(
            resolver.build_protocol_url(&headers, peer, "/sitemap.xml"),
            Some("https://tenant.example.com/sitemap.xml".into())
        );
    }

    #[test]
    fn host_validation_enforces_rfc1123_labels() {
        assert!(is_valid_host("api.example.com", false));
        assert!(!is_valid_host("bad_name.example.com", false));
        assert!(!is_valid_host("-bad.example.com", false));
        assert!(!is_valid_host("bad-.example.com", false));
    }

    #[test]
    fn system_hostname_precedes_hostname_environment_fallback() {
        let mut resolver = resolver();
        resolver.domains.clear();
        resolver.system_host = Some("system.example.com".into());
        resolver.environment_host = Some("environment.example.com".into());
        assert_eq!(
            resolver.build_startup_url("/status"),
            Some("http://system.example.com:8080/status".into())
        );
    }

    #[test]
    fn trusted_proxy_networks_match_only_their_prefixes() {
        let resolver = resolver();
        assert!(resolver.is_trusted_proxy("203.0.113.22".parse().unwrap()));
        assert!(!resolver.is_trusted_proxy("203.0.114.22".parse().unwrap()));
        assert!(resolver.is_trusted_proxy("10.0.0.99".parse().unwrap()));
    }

    #[test]
    fn learned_hosts_are_accepted_only_after_per_host_threshold() {
        let resolver = resolver();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("tenant.example.com"),
        );
        let peer = Some(SocketAddr::from(([203, 0, 113, 7], 5000)));
        assert!(resolver.observe_trusted_proxy(&headers, peer).is_none());
        assert!(resolver.observe_trusted_proxy(&headers, peer).is_none());
        assert_eq!(
            resolver.observe_trusted_proxy(&headers, peer),
            Some(("tenant.example.com".into(), None))
        );
        assert!(
            resolver
                .learned
                .read()
                .unwrap()
                .contains_key("tenant.example.com")
        );
    }

    #[test]
    fn disabled_live_reload_does_not_update_request_resolution() {
        let mut resolver = resolver();
        resolver.domains.clear();
        resolver.live_reload = false;
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("tenant.example.com"),
        );
        let peer = Some(SocketAddr::from(([203, 0, 113, 7], 5000)));
        assert!(resolver.observe_trusted_proxy(&headers, peer).is_none());
        assert!(resolver.observe_trusted_proxy(&headers, peer).is_none());
        assert!(resolver.observe_trusted_proxy(&headers, peer).is_some());
        assert!(resolver.learned.read().unwrap().is_empty());
    }
}
