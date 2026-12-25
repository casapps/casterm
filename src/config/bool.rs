use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use anyhow::anyhow;

static TRUTHY: OnceLock<HashSet<&'static str>> = OnceLock::new();
static FALSY: OnceLock<HashSet<&'static str>> = OnceLock::new();
static WARNED_INVALID: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn truthy_values() -> &'static HashSet<&'static str> {
    TRUTHY.get_or_init(|| {
        [
            "1",
            "y",
            "t",
            "yes",
            "true",
            "on",
            "ok",
            "enable",
            "enabled",
            "yep",
            "yup",
            "yeah",
            "aye",
            "si",
            "oui",
            "da",
            "hai",
            "affirmative",
            "accept",
            "allow",
            "grant",
            "sure",
            "totally",
        ]
        .into_iter()
        .collect()
    })
}

fn falsy_values() -> &'static HashSet<&'static str> {
    FALSY.get_or_init(|| {
        [
            "0", "n", "f", "no", "false", "off", "disable", "disabled", "nope", "nah", "nay",
            "nein", "non", "niet", "iie", "lie", "negative", "reject", "block", "revoke", "deny",
            "never", "noway",
        ]
        .into_iter()
        .collect()
    })
}

pub fn parse_bool(value: &str, default: bool) -> anyhow::Result<bool> {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Ok(default);
    }
    if truthy_values().contains(normalized.as_str()) {
        return Ok(true);
    }
    if falsy_values().contains(normalized.as_str()) {
        return Ok(false);
    }
    Err(anyhow!("invalid boolean value: {normalized:?}"))
}

pub fn parse_bool_or_default(name: &str, value: &str, next_layer: bool) -> bool {
    parse_bool(value, next_layer).unwrap_or_else(|error| {
        let warned = WARNED_INVALID.get_or_init(|| Mutex::new(HashSet::new()));
        let should_warn = warned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned());
        if should_warn {
            tracing::warn!(setting = name, %error, "ignoring invalid boolean configuration value");
        }
        next_layer
    })
}

pub fn is_truthy(value: &str) -> bool {
    truthy_values().contains(value.trim().to_ascii_lowercase().as_str())
}

pub fn is_falsy(value: &str) -> bool {
    falsy_values().contains(value.trim().to_ascii_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_the_specified_truthy_and_falsy_values() {
        for value in [
            "1",
            "y",
            "t",
            "yes",
            "true",
            "on",
            "ok",
            "enable",
            "enabled",
            "yep",
            "yup",
            "yeah",
            "aye",
            "si",
            "oui",
            "da",
            "hai",
            "affirmative",
            "accept",
            "allow",
            "grant",
            "sure",
            "totally",
        ] {
            assert!(parse_bool(value, false).unwrap(), "{value}");
        }
        for value in [
            "0", "n", "f", "no", "false", "off", "disable", "disabled", "nope", "nah", "nay",
            "nein", "non", "niet", "iie", "lie", "negative", "reject", "block", "revoke", "deny",
            "never", "noway",
        ] {
            assert!(!parse_bool(value, true).unwrap(), "{value}");
        }
    }

    #[test]
    fn defaults_empty_inputs_and_rejects_unknown_values() {
        assert!(parse_bool("", true).unwrap());
        assert!(!parse_bool("  ", false).unwrap());
        assert!(parse_bool("maybe", false).is_err());
        assert!(is_truthy("YES"));
        assert!(is_falsy("No"));
    }
}
