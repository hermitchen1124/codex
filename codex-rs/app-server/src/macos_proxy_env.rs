#[cfg(not(target_os = "macos"))]
pub(crate) fn ensure_proxy_env_from_macos_network_settings() {}

#[cfg(target_os = "macos")]
pub(crate) fn ensure_proxy_env_from_macos_network_settings() {
    let Ok(output) = read_scutil_proxy_output() else {
        return;
    };

    let settings = parse_scutil_proxy_output(&output);

    let http_proxy_url = settings.http_url();
    let https_proxy_url = settings.https_url().or_else(|| http_proxy_url.clone());
    let all_proxy_url = settings.socks_url().or_else(|| http_proxy_url.clone());

    let mut applied = false;
    if let Some(url) = http_proxy_url {
        applied |= set_env_if_unset(&["HTTP_PROXY", "http_proxy"], &url);
    }
    if let Some(url) = https_proxy_url {
        applied |= set_env_if_unset(&["HTTPS_PROXY", "https_proxy"], &url);
    }
    if let Some(url) = all_proxy_url {
        applied |= set_env_if_unset(&["ALL_PROXY", "all_proxy"], &url);
    }

    if applied {
        tracing::info!("applied proxy environment variables from macOS system network settings");
    }
}

#[cfg(target_os = "macos")]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ProxySettings {
    http_enabled: bool,
    http_host: Option<String>,
    http_port: Option<u16>,
    https_enabled: bool,
    https_host: Option<String>,
    https_port: Option<u16>,
    socks_enabled: bool,
    socks_host: Option<String>,
    socks_port: Option<u16>,
}

#[cfg(target_os = "macos")]
impl ProxySettings {
    fn http_url(&self) -> Option<String> {
        if !self.http_enabled {
            return None;
        }
        format_proxy_url("http", self.http_host.as_deref(), self.http_port)
    }

    fn https_url(&self) -> Option<String> {
        if !self.https_enabled {
            return None;
        }
        format_proxy_url("http", self.https_host.as_deref(), self.https_port)
    }

    fn socks_url(&self) -> Option<String> {
        if !self.socks_enabled {
            return None;
        }
        format_proxy_url("socks5", self.socks_host.as_deref(), self.socks_port)
    }
}

#[cfg(target_os = "macos")]
fn set_env_if_unset(keys: &[&str], value: &str) -> bool {
    let existing_value = keys.iter().find_map(|key| {
        std::env::var(key)
            .ok()
            .map(|existing| existing.trim().to_string())
            .filter(|existing| !existing.is_empty())
    });
    let value_to_apply = existing_value.as_deref().unwrap_or(value);

    let mut changed = false;
    for key in keys {
        let already_set = std::env::var(key)
            .ok()
            .is_some_and(|existing| !existing.trim().is_empty());
        if already_set {
            continue;
        }
        // SAFETY: this is only called from synchronous process entrypoints before the Tokio runtime
        // and worker threads are created.
        unsafe {
            std::env::set_var(key, value_to_apply);
        }
        changed = true;
    }

    changed
}

#[cfg(target_os = "macos")]
fn read_scutil_proxy_output() -> std::io::Result<String> {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "scutil --proxy exited with status {}",
            output.status
        )));
    }
    String::from_utf8(output.stdout)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

#[cfg(target_os = "macos")]
fn parse_scutil_proxy_output(stdout: &str) -> ProxySettings {
    fn read_string(
        entries: &std::collections::HashMap<String, String>,
        key: &str,
    ) -> Option<String> {
        entries
            .get(key)
            .map(String::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    }

    fn read_enabled(entries: &std::collections::HashMap<String, String>, key: &str) -> bool {
        entries.get(key).is_some_and(|value| value.trim() == "1")
    }

    fn read_port(entries: &std::collections::HashMap<String, String>, key: &str) -> Option<u16> {
        entries
            .get(key)
            .map(String::as_str)
            .map(str::trim)
            .and_then(|value| value.parse::<u16>().ok())
    }

    let mut entries = std::collections::HashMap::new();
    for line in stdout.lines() {
        let Some((raw_key, raw_value)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        entries.insert(key.to_string(), raw_value.trim().to_string());
    }

    ProxySettings {
        http_enabled: read_enabled(&entries, "HTTPEnable"),
        http_host: read_string(&entries, "HTTPProxy"),
        http_port: read_port(&entries, "HTTPPort"),
        https_enabled: read_enabled(&entries, "HTTPSEnable"),
        https_host: read_string(&entries, "HTTPSProxy"),
        https_port: read_port(&entries, "HTTPSPort"),
        socks_enabled: read_enabled(&entries, "SOCKSEnable"),
        socks_host: read_string(&entries, "SOCKSProxy"),
        socks_port: read_port(&entries, "SOCKSPort"),
    }
}

#[cfg(target_os = "macos")]
fn format_proxy_url(scheme: &str, host: Option<&str>, port: Option<u16>) -> Option<String> {
    let host = host?;
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    let port = port?;
    let host = if host.contains(':') && !host.starts_with('[') && !host.ends_with(']') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    Some(format!("{scheme}://{host}:{port}"))
}

#[cfg(target_os = "macos")]
#[cfg(test)]
mod tests {
    use super::ProxySettings;
    use super::format_proxy_url;
    use super::parse_scutil_proxy_output;
    use super::set_env_if_unset;
    use pretty_assertions::assert_eq;
    use serial_test::serial;

    const PROXY_ENV_KEYS: &[&str] = &[
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];

    struct EnvGuard {
        original_values: std::collections::HashMap<&'static str, Option<std::ffi::OsString>>,
    }

    impl EnvGuard {
        fn new(keys: &'static [&'static str]) -> Self {
            let mut original_values = std::collections::HashMap::new();
            for key in keys {
                original_values.insert(*key, std::env::var_os(key));
            }
            Self { original_values }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, value) in &self.original_values {
                // SAFETY: tests in this module use `serial` to avoid concurrent env mutation.
                unsafe {
                    match value {
                        Some(value) => std::env::set_var(*key, value),
                        None => std::env::remove_var(*key),
                    }
                }
            }
        }
    }

    fn clear_proxy_env_vars() {
        for key in PROXY_ENV_KEYS {
            // SAFETY: tests in this module use `serial` to avoid concurrent env mutation.
            unsafe {
                std::env::remove_var(key);
            }
        }
    }

    #[test]
    fn parse_scutil_proxy_output_reads_http_https_and_socks_entries() {
        let stdout = r#"
<dictionary> {
  HTTPEnable : 1
  HTTPPort : 7897
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7898
  HTTPSProxy : 127.0.0.2
  SOCKSEnable : 1
  SOCKSPort : 7899
  SOCKSProxy : 127.0.0.3
}
"#;

        let parsed = parse_scutil_proxy_output(stdout);
        assert_eq!(
            parsed,
            ProxySettings {
                http_enabled: true,
                http_host: Some("127.0.0.1".to_string()),
                http_port: Some(7897),
                https_enabled: true,
                https_host: Some("127.0.0.2".to_string()),
                https_port: Some(7898),
                socks_enabled: true,
                socks_host: Some("127.0.0.3".to_string()),
                socks_port: Some(7899),
            }
        );
        assert_eq!(parsed.http_url(), Some("http://127.0.0.1:7897".to_string()));
        assert_eq!(
            parsed.https_url(),
            Some("http://127.0.0.2:7898".to_string())
        );
        assert_eq!(
            parsed.socks_url(),
            Some("socks5://127.0.0.3:7899".to_string())
        );
    }

    #[test]
    fn parse_scutil_proxy_output_ignores_disabled_sections() {
        let stdout = r#"
<dictionary> {
  HTTPEnable : 0
  HTTPPort : 7897
  HTTPProxy : 127.0.0.1
  SOCKSEnable : 0
  SOCKSProxy : 127.0.0.1
  SOCKSPort : 7897
}
"#;

        let parsed = parse_scutil_proxy_output(stdout);
        assert_eq!(parsed.http_url(), None);
        assert_eq!(parsed.socks_url(), None);
    }

    #[test]
    fn format_proxy_url_wraps_ipv6_hosts() {
        assert_eq!(
            format_proxy_url("http", Some("::1"), Some(7897)),
            Some("http://[::1]:7897".to_string())
        );
    }

    #[test]
    #[serial]
    fn set_env_if_unset_sets_both_aliases_when_missing() {
        let _guard = EnvGuard::new(PROXY_ENV_KEYS);
        clear_proxy_env_vars();

        assert_eq!(
            set_env_if_unset(&["HTTP_PROXY", "http_proxy"], "http://127.0.0.1:7897"),
            true
        );
        assert_eq!(
            std::env::var("HTTP_PROXY").ok(),
            Some("http://127.0.0.1:7897".to_string())
        );
        assert_eq!(
            std::env::var("http_proxy").ok(),
            Some("http://127.0.0.1:7897".to_string())
        );
    }

    #[test]
    #[serial]
    fn set_env_if_unset_backfills_missing_alias_from_existing_value() {
        let _guard = EnvGuard::new(PROXY_ENV_KEYS);
        clear_proxy_env_vars();
        // SAFETY: tests in this module use `serial` to avoid concurrent env mutation.
        unsafe {
            std::env::set_var("HTTP_PROXY", "http://127.0.0.1:1111");
        }

        assert_eq!(
            set_env_if_unset(&["HTTP_PROXY", "http_proxy"], "http://127.0.0.1:7897"),
            true
        );
        assert_eq!(
            std::env::var("HTTP_PROXY").ok(),
            Some("http://127.0.0.1:1111".to_string())
        );
        assert_eq!(
            std::env::var("http_proxy").ok(),
            Some("http://127.0.0.1:1111".to_string())
        );
    }
}
