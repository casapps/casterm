use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::support::error::{CastermError, Result};

const MAX_RECORDS_PER_USER: usize = 64;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistryState {
    Live,
    Unconfirmed,
    Gone,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RegistryRecord {
    pub username: String,
    pub uid: String,
    pub name: String,
    pub surface: String,
    pub title: String,
    pub pid: u32,
    pub version: String,
    pub protocol: u32,
    pub boot_id: String,
    #[serde(deserialize_with = "deserialize_started_at")]
    pub started_at: String,
    pub state: RegistryState,
}

#[derive(Deserialize, Serialize)]
struct RegistryFile {
    version: u32,
    records: Vec<RegistryRecord>,
}

pub struct RegistryStore {
    path: PathBuf,
    boot_id: String,
    records: Vec<RegistryRecord>,
}

impl RegistryStore {
    pub fn open(path: impl AsRef<Path>, boot_id: String) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let parent = path.parent().ok_or_else(|| {
            CastermError::Config("registry path must have a parent directory".into())
        })?;
        fs::create_dir_all(parent).map_err(registry_io_error)?;
        set_directory_mode(parent)?;

        let mut store = Self {
            path,
            boot_id,
            records: Vec::new(),
        };
        match fs::read(&store.path) {
            Ok(bytes) => {
                let parsed = serde_json::from_slice::<RegistryFile>(&bytes);
                match parsed {
                    Ok(file) if file.version == 1 && valid_records(&file.records) => {
                        store.records = file.records;
                        let mut changed = false;
                        for record in &mut store.records {
                            let state = if record.boot_id == store.boot_id
                                && process_is_running(record.pid)
                            {
                                RegistryState::Unconfirmed
                            } else {
                                RegistryState::Gone
                            };
                            changed |= record.state != state;
                            record.state = state;
                        }
                        if changed {
                            store.persist()?;
                        }
                    }
                    _ => {
                        let corrupt = store.path.with_file_name("sockets.json.corrupt");
                        fs::rename(&store.path, &corrupt).map_err(registry_io_error)?;
                        tracing::error!(path = %store.path.display(), "registry file was damaged and moved aside");
                        return Ok(store);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(registry_io_error(error)),
        }
        set_file_mode(&store.path)?;
        Ok(store)
    }

    pub fn records_for(&self, username: &str, uid: &str) -> Vec<RegistryRecord> {
        let mut records = self
            .records
            .iter()
            .filter(|record| record.username == username && record.uid == uid)
            .cloned()
            .collect::<Vec<_>>();
        records.sort_by(|left, right| {
            left.name
                .to_lowercase()
                .cmp(&right.name.to_lowercase())
                .then_with(|| left.name.cmp(&right.name))
        });
        records
    }

    pub fn record_for(&self, username: &str, uid: &str, name: &str) -> Option<RegistryRecord> {
        self.records
            .iter()
            .find(|record| {
                record.username == username
                    && record.uid == uid
                    && record.name.eq_ignore_ascii_case(name)
            })
            .cloned()
    }

    pub fn register(&mut self, mut record: RegistryRecord) -> Result<()> {
        if !valid_name(&record.name)
            || record.username.is_empty()
            || record.uid.is_empty()
            || record.pid == 0
            || record.version.is_empty()
            || record.protocol == 0
            || record.surface.is_empty()
        {
            return Err(CastermError::Config("invalid registry record".into()));
        }
        record.title = clean_title(&record.title);
        record.boot_id.clone_from(&self.boot_id);
        record.state = RegistryState::Live;
        let existing = self.records.iter().position(|stored| {
            stored.username == record.username
                && stored.uid == record.uid
                && stored.name.eq_ignore_ascii_case(&record.name)
        });
        if let Some(index) = existing {
            if self.records[index].state == RegistryState::Live {
                return Err(CastermError::Config("duplicate live socket name".into()));
            }
            self.records[index] = record;
        } else {
            let count = self
                .records
                .iter()
                .filter(|stored| stored.username == record.username && stored.uid == record.uid)
                .count();
            if count >= MAX_RECORDS_PER_USER {
                let oldest_gone = self
                    .records
                    .iter()
                    .enumerate()
                    .filter(|(_, stored)| {
                        stored.username == record.username
                            && stored.uid == record.uid
                            && stored.state == RegistryState::Gone
                    })
                    .min_by(|(_, left), (_, right)| left.started_at.cmp(&right.started_at))
                    .map(|(index, _)| index)
                    .ok_or_else(|| {
                        CastermError::Config("per-user socket registry limit reached".into())
                    })?;
                self.records.remove(oldest_gone);
            }
            self.records.push(record);
        }
        self.persist()
    }

    pub fn heartbeat(
        &mut self,
        username: &str,
        uid: &str,
        name: &str,
        title: &str,
    ) -> Result<bool> {
        if !valid_name(name) {
            return Err(CastermError::Config("invalid socket name".into()));
        }
        let Some(record) = self.records.iter_mut().find(|record| {
            record.username == username
                && record.uid == uid
                && record.name.eq_ignore_ascii_case(name)
        }) else {
            return Ok(false);
        };
        let clean_title = clean_title(title);
        let changed = record.title != clean_title || record.state != RegistryState::Live;
        record.title = clean_title;
        record.state = RegistryState::Live;
        record.boot_id.clone_from(&self.boot_id);
        if changed {
            self.persist()?;
        }
        Ok(true)
    }

    pub fn deregister(&mut self, username: &str, uid: &str, name: &str) -> Result<bool> {
        if !valid_name(name) {
            return Err(CastermError::Config("invalid socket name".into()));
        }
        let before = self.records.len();
        self.records.retain(|record| {
            !(record.username == username
                && record.uid == uid
                && record.name.eq_ignore_ascii_case(name))
        });
        if self.records.len() == before {
            return Ok(false);
        }
        self.persist()?;
        Ok(true)
    }

    fn persist(&self) -> Result<()> {
        let parent = self.path.parent().ok_or_else(|| {
            CastermError::Config("registry path must have a parent directory".into())
        })?;
        let bytes = serde_json::to_vec(&RegistryFile {
            version: 1,
            records: self.records.clone(),
        })
        .map_err(|_| CastermError::Config("cannot encode socket registry".into()))?;
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = self
            .path
            .with_file_name(format!(".registry-{}-{sequence}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary).map_err(registry_io_error)?;
        let write_result = file.write_all(&bytes).and_then(|()| file.sync_all());
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temporary);
            return Err(registry_io_error(error));
        }
        fs::rename(&temporary, &self.path).map_err(registry_io_error)?;
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(registry_io_error)?;
        set_file_mode(&self.path)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct StoredWebToken {
    uid: String,
    hash: Option<String>,
    generation: u64,
    status: String,
}

#[derive(Deserialize, Serialize)]
struct TokenFile {
    version: u32,
    users: HashMap<String, StoredWebToken>,
}

pub struct BrokerTokenStore {
    path: PathBuf,
    users: HashMap<String, StoredWebToken>,
}

impl BrokerTokenStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let parent = path.parent().ok_or_else(|| {
            CastermError::Config("token store path must have a parent directory".into())
        })?;
        fs::create_dir_all(parent).map_err(registry_io_error)?;
        set_directory_mode(parent)?;
        let users = match fs::read(&path) {
            Ok(bytes) => {
                let file = serde_json::from_slice::<TokenFile>(&bytes)
                    .map_err(|_| CastermError::Config("token store is damaged".into()))?;
                if file.version != 1 || !valid_token_records(&file.users) {
                    return Err(CastermError::Config("token store is damaged".into()));
                }
                file.users
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(error) => return Err(registry_io_error(error)),
        };
        set_file_mode(&path)?;
        Ok(Self { path, users })
    }

    pub fn set_web(&mut self, username: &str, uid: &str, hash: &str) -> Result<u64> {
        if username.is_empty() || uid.is_empty() || !valid_hash(hash) {
            return Err(CastermError::Config("invalid web token record".into()));
        }
        if let Some(record) = self.users.get(username)
            && record.uid == uid
            && record.status == "active"
            && record.hash.as_deref() == Some(hash)
        {
            return Ok(record.generation);
        }
        let generation = self
            .users
            .get(username)
            .map_or(1, |record| record.generation.saturating_add(1));
        self.users.insert(
            username.to_owned(),
            StoredWebToken {
                uid: uid.to_owned(),
                hash: Some(hash.to_owned()),
                generation,
                status: "active".into(),
            },
        );
        self.persist()?;
        Ok(generation)
    }

    pub fn revoke_web(&mut self, username: &str, uid: &str) -> Result<(bool, u64)> {
        let Some(record) = self.users.get(username) else {
            return Ok((false, 0));
        };
        if record.uid != uid {
            return Ok((false, record.generation));
        }
        if record.status == "disabled" && record.hash.is_none() {
            return Ok((false, record.generation));
        }
        let generation = record.generation.saturating_add(1);
        if let Some(record) = self.users.get_mut(username) {
            record.hash = None;
            record.status = "disabled".into();
            record.generation = generation;
        }
        self.persist()?;
        Ok((true, generation))
    }

    pub fn records(&self) -> Vec<(String, String, Option<String>, String, u64)> {
        self.users
            .iter()
            .map(|(username, record)| {
                (
                    username.clone(),
                    record.uid.clone(),
                    record.hash.clone(),
                    record.status.clone(),
                    record.generation,
                )
            })
            .collect()
    }

    pub fn resolve_web_hash(&self, hash: &str) -> Option<(String, String, u64)> {
        if !valid_hash(hash) {
            return None;
        }
        let mut resolved = None;
        for (username, record) in &self.users {
            let matches = record.status == "active"
                && record
                    .hash
                    .as_deref()
                    .is_some_and(|stored| constant_time_eq(stored.as_bytes(), hash.as_bytes()));
            if matches {
                resolved = Some((username.clone(), record.uid.clone(), record.generation));
            }
        }
        resolved
    }

    pub fn hash_is_owned_by_another_user(&self, username: &str, hash: &str) -> bool {
        self.users.iter().any(|(owner, record)| {
            owner != username
                && record.status == "active"
                && record
                    .hash
                    .as_deref()
                    .is_some_and(|stored| constant_time_eq(stored.as_bytes(), hash.as_bytes()))
        })
    }

    fn persist(&self) -> Result<()> {
        let parent = self.path.parent().ok_or_else(|| {
            CastermError::Config("token store path must have a parent directory".into())
        })?;
        let bytes = serde_json::to_vec(&TokenFile {
            version: 1,
            users: self.users.clone(),
        })
        .map_err(|_| CastermError::Config("cannot encode token store".into()))?;
        atomic_private_write(&self.path, parent, &bytes)
    }
}

fn valid_token_records(users: &HashMap<String, StoredWebToken>) -> bool {
    users.iter().all(|(username, record)| {
        !username.is_empty()
            && !record.uid.is_empty()
            && record.generation > 0
            && matches!(record.status.as_str(), "active" | "disabled")
            && record.hash.as_deref().is_none_or(valid_hash)
            && (record.status == "active") == record.hash.is_some()
    })
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

pub fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn atomic_private_write(path: &Path, parent: &Path, bytes: &[u8]) -> Result<()> {
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_file_name(format!(".store-{}-{sequence}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary).map_err(registry_io_error)?;
    let write_result = file.write_all(bytes).and_then(|()| file.sync_all());
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temporary);
        return Err(registry_io_error(error));
    }
    fs::rename(&temporary, path).map_err(registry_io_error)?;
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(registry_io_error)?;
    set_file_mode(path)
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub fn clean_title(title: &str) -> String {
    let mut clean = String::new();
    for character in title.chars().filter(|character| !character.is_control()) {
        if clean.len() + character.len_utf8() > 256 {
            break;
        }
        clean.push(character);
    }
    clean
}

fn valid_records(records: &[RegistryRecord]) -> bool {
    records.iter().all(|record| {
        valid_name(&record.name)
            && !record.username.is_empty()
            && !record.uid.is_empty()
            && record.pid > 0
            && record.title.len() <= 256
            && valid_started_at(&record.started_at)
    })
}

pub fn rfc3339_utc_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    rfc3339_utc_from_seconds(seconds)
}

fn rfc3339_utc_from_seconds(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        day_seconds / 3_600,
        day_seconds % 3_600 / 60,
        day_seconds % 60
    )
}

fn deserialize_started_at<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StoredTimestamp {
        Rfc3339(String),
        UnixSeconds(u64),
    }

    match StoredTimestamp::deserialize(deserializer)? {
        StoredTimestamp::Rfc3339(value) => Ok(value),
        StoredTimestamp::UnixSeconds(value) => Ok(rfc3339_utc_from_seconds(value)),
    }
}

fn valid_started_at(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[19] == b'Z'
        && bytes.iter().enumerate().all(|(index, byte)| {
            matches!(index, 4 | 7 | 10 | 13 | 16 | 19) || byte.is_ascii_digit()
        })
        && (1..=12).contains(&value[5..7].parse::<u8>().unwrap_or_default())
        && (1..=31).contains(&value[8..10].parse::<u8>().unwrap_or_default())
        && value[11..13].parse::<u8>().is_ok_and(|hour| hour < 24)
        && value[14..16].parse::<u8>().is_ok_and(|minute| minute < 60)
        && value[17..19].parse::<u8>().is_ok_and(|second| second < 60)
}

fn process_is_running(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn set_directory_mode(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(registry_io_error)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn set_file_mode(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(registry_io_error)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn registry_io_error(error: std::io::Error) -> CastermError {
    CastermError::Config(format!("socket registry operation failed: {error}"))
}

pub fn current_boot_id() -> String {
    #[cfg(target_os = "linux")]
    if let Ok(id) = fs::read_to_string("/proc/sys/kernel/random/boot_id") {
        return id.trim().to_owned();
    }
    format!(
        "process-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, title: &str) -> RegistryRecord {
        RegistryRecord {
            username: "alice".into(),
            uid: "1000".into(),
            name: name.into(),
            surface: "tui".into(),
            title: title.into(),
            pid: std::process::id(),
            version: "1.0.0".into(),
            protocol: 1,
            boot_id: String::new(),
            started_at: "2026-12-27T12:00:00Z".into(),
            state: RegistryState::Gone,
        }
    }

    #[test]
    fn registry_register_heartbeat_restart_and_deregister_preserve_owner_scope() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state/sockets.json");
        let mut registry = RegistryStore::open(&path, "boot-1".into()).unwrap();
        registry.register(record("beta", "first\n title")).unwrap();
        registry.register(record("Alpha", "alpha")).unwrap();

        let records = registry.records_for("alice", "1000");
        assert_eq!(records[0].name, "Alpha");
        assert_eq!(records[1].title, "first title");
        assert!(registry.records_for("alice", "1001").is_empty());
        assert_eq!(
            registry.record_for("alice", "1000", "BETA").unwrap().name,
            "beta"
        );
        assert!(registry.register(record("BETA", "duplicate")).is_err());
        assert!(registry.register(record("bad/name", "invalid")).is_err());
        assert!(!registry.heartbeat("bob", "1000", "beta", "other").unwrap());
        assert!(
            registry
                .heartbeat("alice", "1000", "BETA", "updated\u{1b}[31m title")
                .unwrap()
        );
        assert_eq!(
            registry.record_for("alice", "1000", "beta").unwrap().title,
            "updated[31m title"
        );

        let mut reopened = RegistryStore::open(&path, "boot-1".into()).unwrap();
        assert_eq!(
            reopened.record_for("alice", "1000", "beta").unwrap().state,
            RegistryState::Unconfirmed
        );
        assert!(
            reopened
                .heartbeat("alice", "1000", "beta", "restored")
                .unwrap()
        );
        assert!(reopened.deregister("alice", "1000", "beta").unwrap());
        assert!(!reopened.deregister("alice", "1000", "beta").unwrap());
        assert!(
            reopened
                .deregister("alice", "1000", "invalid/name")
                .is_err()
        );
    }

    #[test]
    fn registry_rejects_corrupt_files_and_validates_legacy_timestamps() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sockets.json");
        fs::write(&path, b"not-json").unwrap();
        let registry = RegistryStore::open(&path, "boot-1".into()).unwrap();
        assert!(registry.records_for("alice", "1000").is_empty());
        assert!(path.with_file_name("sockets.json.corrupt").exists());

        let record = serde_json::json!({
            "username":"alice", "uid":"1000", "name":"main", "surface":"tui",
            "title":"main", "pid":std::process::id(), "version":"1.0.0", "protocol":1,
            "boot_id":"boot-1", "started_at":0, "state":"live"
        });
        let decoded: RegistryRecord = serde_json::from_value(record).unwrap();
        assert_eq!(decoded.started_at, "1970-01-01T00:00:00Z");
        assert!(!valid_started_at("2026-13-27T12:00:00Z"));
        assert!(!valid_started_at("2026-12-27T24:00:00Z"));
        assert!(valid_started_at("2026-12-27T12:00:00Z"));
        assert!(valid_name(&"a".repeat(64)));
        assert!(!valid_name(&"a".repeat(65)));
        assert_eq!(rfc3339_utc_from_seconds(0), "1970-01-01T00:00:00Z");
        assert!(valid_started_at(&rfc3339_utc_now()));
        assert!(!current_boot_id().is_empty());
    }

    #[test]
    fn broker_token_store_enforces_generation_ownership_and_persistence() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state/tokens.json");
        let mut tokens = BrokerTokenStore::open(&path).unwrap();
        assert!(tokens.set_web("", "1000", &"a".repeat(64)).is_err());
        assert!(tokens.set_web("alice", "1000", "bad").is_err());
        let alice_hash = "a".repeat(64);
        assert_eq!(tokens.set_web("alice", "1000", &alice_hash).unwrap(), 1);
        assert_eq!(tokens.set_web("alice", "1000", &alice_hash).unwrap(), 1);
        assert_eq!(
            tokens.resolve_web_hash(&alice_hash),
            Some(("alice".into(), "1000".into(), 1))
        );
        assert!(tokens.hash_is_owned_by_another_user("bob", &alice_hash));
        assert!(!tokens.hash_is_owned_by_another_user("alice", &alice_hash));

        let bob_hash = "b".repeat(64);
        assert_eq!(tokens.set_web("alice", "1000", &bob_hash).unwrap(), 2);
        assert_eq!(tokens.resolve_web_hash(&alice_hash), None);
        assert_eq!(
            tokens.resolve_web_hash(&bob_hash),
            Some(("alice".into(), "1000".into(), 2))
        );
        assert_eq!(tokens.revoke_web("alice", "other-uid").unwrap(), (false, 2));
        assert_eq!(tokens.revoke_web("missing", "1000").unwrap(), (false, 0));
        assert_eq!(tokens.revoke_web("alice", "1000").unwrap(), (true, 3));
        assert_eq!(tokens.revoke_web("alice", "1000").unwrap(), (false, 3));
        assert_eq!(tokens.resolve_web_hash(&bob_hash), None);
        assert_eq!(
            tokens.records(),
            vec![("alice".into(), "1000".into(), None, "disabled".into(), 3)]
        );

        let reopened = BrokerTokenStore::open(&path).unwrap();
        assert_eq!(reopened.records(), tokens.records());
        assert!(valid_token_records(&reopened.users));
        assert!(valid_token_records(&HashMap::new()));
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"diff"));
        assert!(valid_hash(&"a".repeat(64)));
        assert!(!valid_hash(&"A".repeat(64)));
        assert_eq!(clean_title(&"x".repeat(300)).len(), 256);
    }
}
