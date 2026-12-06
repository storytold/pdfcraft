//! Machine-wide administrator policy to turn off update checks and prompts (#9314).
//!
//! Checked once at startup from two sources:
//! - Windows policy registry: `HKEY_LOCAL_MACHINE\SOFTWARE\Policies\PdfCraft`,
//!   `REG_DWORD` value `DisableUpdateCheck` (any non-zero value disables updates).
//! - All native platforms: environment variable `PDFCRAFT_DISABLE_UPDATE_CHECK` set to `1` or
//!   `true` (case-insensitive).
//!
//! Any missing key, permission error or unexpected value counts as policy not set: reading the
//! policy never panics and never blocks startup.

/// Environment variable an administrator can set machine-wide to disable update checks.
pub const ENV_VAR: &str = "PDFCRAFT_DISABLE_UPDATE_CHECK";

/// Windows policy registry subkey under `HKEY_LOCAL_MACHINE`.
pub const REGISTRY_SUBKEY: &str = r"SOFTWARE\Policies\PdfCraft";

/// `REG_DWORD` value name under [`REGISTRY_SUBKEY`] (non-zero disables updates).
pub const REGISTRY_VALUE: &str = "DisableUpdateCheck";

/// Parses the raw value of [`ENV_VAR`]: `"1"` or `"true"` (ASCII case-insensitive, surrounding
/// whitespace ignored) turns updates off; everything else (`"0"`, empty, missing, garbage) leaves
/// the policy unset.
pub fn parse_env_value(value: Option<&str>) -> bool {
    value.is_some_and(|raw| {
        let trimmed = raw.trim();
        trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
    })
}

/// Parses a `REG_DWORD` value of [`REGISTRY_VALUE`]: any non-zero value turns updates off; `0` or
/// missing leaves the policy unset.
pub fn parse_registry_dword(value: Option<u32>) -> bool {
    value.is_some_and(|dword| dword != 0)
}

/// Evaluates the combined administrator update policy from raw environment and registry inputs.
/// Either source disabling updates turns update checks off.
pub fn is_disabled(env_value: Option<&str>, registry_dword: Option<u32>) -> bool {
    parse_env_value(env_value) || parse_registry_dword(registry_dword)
}

/// Reads `REG_DWORD` `value_name` from `HKEY_LOCAL_MACHINE\<subkey>` via the safe `winsafe`
/// `RegGetValueW` wrapper. Any missing key, wrong value type or access error returns `None`.
#[cfg(windows)]
fn read_registry_dword(subkey: &str, value_name: &str) -> Option<u32> {
    match winsafe::HKEY::LOCAL_MACHINE.RegGetValue(Some(subkey), Some(value_name), winsafe::co::RRF::RT_REG_DWORD) {
        Ok(winsafe::RegistryValue::Dword(value)) => Some(value),
        Ok(_) | Err(_) => None,
    }
}

/// Reads the machine-wide update policy once from the environment and (on Windows) the policy
/// registry. Never blocks or fails startup; any read error counts as policy not set.
pub fn updates_disabled_by_policy() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        false
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let env_value = std::env::var(ENV_VAR).ok();
        #[cfg(windows)]
        let registry_dword = read_registry_dword(REGISTRY_SUBKEY, REGISTRY_VALUE);
        #[cfg(not(windows))]
        let registry_dword = None;
        is_disabled(env_value.as_deref(), registry_dword)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::{REGISTRY_VALUE, read_registry_dword};
    use super::{is_disabled, parse_env_value, parse_registry_dword};

    #[test]
    fn env_value_parsing() {
        for off in ["1", "true", "TRUE", "True", " 1 ", "\ttrue\n"] {
            assert!(parse_env_value(Some(off)), "{off:?} must disable updates");
        }
        for unset in [None, Some(""), Some("   "), Some("0"), Some("false"), Some("FALSE"), Some("2"), Some("yes"), Some("garbage")] {
            assert!(!parse_env_value(unset), "{unset:?} must leave the policy unset");
        }
    }

    #[test]
    fn registry_dword_parsing() {
        assert!(!parse_registry_dword(None));
        assert!(!parse_registry_dword(Some(0)));
        assert!(parse_registry_dword(Some(1)));
        assert!(parse_registry_dword(Some(2)));
        assert!(parse_registry_dword(Some(u32::MAX)));
    }

    #[test]
    fn combined_policy_disables_when_either_source_is_set() {
        assert!(!is_disabled(None, None));
        assert!(!is_disabled(Some("0"), Some(0)));
        assert!(!is_disabled(Some("garbage"), Some(0)));
        assert!(is_disabled(Some("1"), None));
        assert!(is_disabled(Some("TRUE"), Some(0)));
        assert!(is_disabled(None, Some(1)));
        assert!(is_disabled(Some("0"), Some(1)));
        assert!(is_disabled(Some("garbage"), Some(1)));
    }

    #[cfg(windows)]
    #[test]
    fn missing_registry_key_returns_not_set() {
        let dword = read_registry_dword(r"SOFTWARE\Policies\PdfCraft\NonExistentKeyForTest9314", REGISTRY_VALUE);
        assert_eq!(dword, None);
        assert!(!is_disabled(None, dword));
    }
}
