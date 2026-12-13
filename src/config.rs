use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

const DEFAULT_ECLIPSE_URL: &str = "http://localhost:8124";

#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    pub eclipse_url: String,
    pub bearer_token: Option<String>,
    pub connect_timeout: u64,
    pub operation_timeout: u64,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("eclipse_url", &self.eclipse_url)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("connect_timeout", &self.connect_timeout)
            .field("operation_timeout", &self.operation_timeout)
            .finish()
    }
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        parse_eclipse_url(&self.eclipse_url)?;
        if self.connect_timeout == 0
            || self.operation_timeout == 0
            || self.connect_timeout > 86400
            || self.operation_timeout > 86400
        {
            bail!("Timeouts must be between 1 and 86400 seconds");
        }
        if self
            .bearer_token
            .as_ref()
            .is_some_and(|s| s.trim().is_empty() || s.contains(['\r', '\n']))
        {
            bail!("Bearer token must be nonempty and contain no newlines");
        }
        Ok(())
    }

    pub fn connect_duration(&self) -> Duration {
        Duration::from_secs(self.connect_timeout)
    }
    pub fn operation_duration(&self) -> Duration {
        Duration::from_secs(self.operation_timeout)
    }

    pub fn redact(&self, message: impl AsRef<str>) -> String {
        redact_tokens(message.as_ref(), [self.bearer_token.as_deref()])
    }
}

fn parse_eclipse_url(value: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(value).context("Invalid Eclipse URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("Eclipse URL must be an HTTP(S) base URL without credentials, query or fragment");
    }
    Ok(url)
}

/// Replace every nonempty token occurrence with `[REDACTED]`; absent or empty tokens are ignored.
pub fn redact_tokens<'a>(
    message: &str,
    tokens: impl IntoIterator<Item = Option<&'a str>>,
) -> String {
    tokens
        .into_iter()
        .flatten()
        .filter(|token| !token.is_empty())
        .fold(message.to_owned(), |text, token| {
            text.replace(token, "[REDACTED]")
        })
}

/// Seconds of daemon inactivity before shutdown, from `ECLIPSECTL_DAEMON_IDLE_TIMEOUT`.
pub fn daemon_idle_timeout(value: Option<&str>) -> Result<Duration> {
    let Some(raw) = value else {
        return Ok(Duration::from_secs(300));
    };
    match raw.trim().parse::<u64>() {
        Ok(seconds) if (1..=86400).contains(&seconds) => Ok(Duration::from_secs(seconds)),
        _ => bail!(
            "ECLIPSECTL_DAEMON_IDLE_TIMEOUT must be an integer number of seconds from 1 to 86400"
        ),
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub eclipse_url: Option<String>,
    pub bearer_token: Option<String>,
    pub connect_timeout: Option<u64>,
    pub operation_timeout: Option<u64>,
}

pub fn user_config_path() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("Cannot locate user configuration directory")?
        .join("eclipsectl-cli/config.toml"))
}

fn read_settings(path: &Path) -> Result<Settings> {
    match fs::read_to_string(path) {
        Ok(text) => toml::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|_| anyhow::anyhow!("Invalid TOML configuration: {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e).with_context(|| format!("Cannot read {}", path.display())),
    }
}

fn read_project_settings(cwd: &Path) -> Result<Settings> {
    let preferred = cwd.join(".config/eclipsectl-cli/config.toml");
    if preferred
        .try_exists()
        .with_context(|| format!("Cannot inspect {}", preferred.display()))?
    {
        read_settings(&preferred)
    } else {
        read_settings(&cwd.join(".eclipsectl.toml"))
    }
}

pub fn load(overrides: &Settings, cwd: &Path) -> Result<Config> {
    let user = read_settings(&user_config_path()?)?;
    let project = read_project_settings(cwd)?;
    resolve(overrides, &std::env::vars().collect(), &project, &user)
}

pub fn resolve(
    cli: &Settings,
    env: &HashMap<String, String>,
    project: &Settings,
    user: &Settings,
) -> Result<Config> {
    let explicit_url = cli.eclipse_url.as_ref().or_else(|| env.get("ECLIPSE_URL"));
    let reference_url = user.eclipse_url.as_deref().unwrap_or(DEFAULT_ECLIPSE_URL);
    let explicit_token = cli
        .bearer_token
        .as_ref()
        .or_else(|| env.get("ECLIPSE_TOKEN"));
    let token = explicit_token
        .or(project.bearer_token.as_ref())
        .or(user.bearer_token.as_ref());
    if let Some(project_url) = project
        .eclipse_url
        .as_deref()
        .filter(|_| explicit_url.is_none())
        && token.is_some()
        && (explicit_token.is_some() || project.bearer_token.is_none())
    {
        let project_origin = parse_eclipse_url(project_url)?.origin();
        let matches_reference =
            parse_eclipse_url(reference_url).is_ok_and(|url| url.origin() == project_origin);
        if !matches_reference {
            bail!(
                "Project Eclipse URL cannot use a bearer token from outside the project. Set --eclipse-url or ECLIPSE_URL to approve the destination explicitly"
            );
        }
    }
    let env_number = |key: &str| -> Result<Option<u64>> {
        env.get(key)
            .map(|s| {
                s.parse()
                    .with_context(|| format!("{key} must be a positive integer"))
            })
            .transpose()
    };
    let config = Config {
        eclipse_url: explicit_url
            .or(project.eclipse_url.as_ref())
            .map_or(reference_url, String::as_str)
            .to_owned(),
        bearer_token: token.cloned(),
        connect_timeout: cli
            .connect_timeout
            .or(if cli.connect_timeout.is_none() {
                env_number("ECLIPSE_CONNECT_TIMEOUT")?
            } else {
                None
            })
            .or(project.connect_timeout)
            .or(user.connect_timeout)
            .unwrap_or(30),
        operation_timeout: cli
            .operation_timeout
            .or(if cli.operation_timeout.is_none() {
                env_number("ECLIPSE_OPERATION_TIMEOUT")?
            } else {
                None
            })
            .or(project.operation_timeout)
            .or(user.operation_timeout)
            .unwrap_or(300),
    };
    config.validate()?;
    Ok(config)
}

pub fn migrate(from: &Path, to: &Path) -> Result<()> {
    let input: serde_json::Value =
        serde_json::from_str(fs::read_to_string(from)?.trim_start_matches('\u{feff}'))
            .map_err(|_| anyhow::anyhow!("Invalid JSON configuration"))?;
    let obj = input
        .as_object()
        .context("JSON configuration must be an object")?;
    for key in obj.keys() {
        if !["eclipse_url", "bearer_token", "timeout", "verbose"].contains(&key.as_str()) {
            bail!("Unknown legacy configuration field: {key}");
        }
    }
    let string = |key: &str| -> Result<Option<String>> {
        obj.get(key)
            .filter(|v| !v.is_null())
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .with_context(|| format!("{key} must be a string"))
            })
            .transpose()
    };
    let settings = Settings {
        eclipse_url: string("eclipse_url")?,
        bearer_token: string("bearer_token")?,
        connect_timeout: obj
            .get("timeout")
            .map(|v| v.as_u64().context("timeout must be a positive integer"))
            .transpose()?,
        operation_timeout: None,
    };
    resolve(
        &settings,
        &HashMap::new(),
        &Settings::default(),
        &Settings::default(),
    )?;
    let output = toml::to_string_pretty(&settings)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(to)
        .context("Cannot create destination (it must not already exist)")?;
    file.write_all(b"# Migrated by eclipsectl. Prefer ECLIPSE_TOKEN for secrets.\n")?;
    file.write_all(output.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_url_compares_parsed_origins_and_preserves_the_configured_url() {
        let cli = Settings::default();
        let env = HashMap::new();
        let user = Settings {
            eclipse_url: Some("https://localhost/base".into()),
            bearer_token: Some("test-user-token".into()),
            ..Settings::default()
        };
        for (url, allowed) in [
            ("https://LOCALHOST:443/other/", true),
            ("http://localhost:443/base", false),
            ("https://127.0.0.1:443/base", false),
            ("https://localhost:8443/base", false),
        ] {
            let project = Settings {
                eclipse_url: Some(url.into()),
                ..Settings::default()
            };
            let result = resolve(&cli, &env, &project, &user);
            if allowed {
                let config = result.unwrap();
                assert_eq!(config.eclipse_url, url);
                assert_eq!(config.bearer_token.as_deref(), Some("test-user-token"));
            } else {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("Project Eclipse URL"));
                assert!(!error.contains("test-user-token"));
                assert!(!error.contains(url));
            }
        }
    }

    #[test]
    fn project_origin_check_uses_the_effective_token_and_url_sources() {
        let mut cli = Settings::default();
        let mut env = HashMap::new();
        let user = Settings::default();
        let mut project = Settings {
            eclipse_url: Some("http://localhost:8765".into()),
            ..Settings::default()
        };
        let config = resolve(&cli, &env, &project, &user).unwrap();
        assert!(config.bearer_token.is_none());
        project.bearer_token = Some("test-project-token".into());
        let config = resolve(&cli, &env, &project, &user).unwrap();
        assert_eq!(config.bearer_token.as_deref(), Some("test-project-token"));
        env.insert("ECLIPSE_TOKEN".into(), "test-environment-token".into());
        assert!(resolve(&cli, &env, &project, &user).is_err());
        cli.bearer_token = Some("test-cli-token".into());
        assert!(resolve(&cli, &HashMap::new(), &project, &user).is_err());

        env.insert("ECLIPSE_URL".into(), "http://localhost:8765".into());
        let config = resolve(&Settings::default(), &env, &project, &user).unwrap();
        assert_eq!(config.eclipse_url, "http://localhost:8765");
        assert_eq!(
            config.bearer_token.as_deref(),
            Some("test-environment-token")
        );
        cli.eclipse_url = Some("http://localhost:8766".into());
        let config = resolve(&cli, &env, &project, &user).unwrap();
        assert_eq!(config.eclipse_url, "http://localhost:8766");
        assert_eq!(config.bearer_token.as_deref(), Some("test-cli-token"));

        env.remove("ECLIPSE_URL");
        project.eclipse_url = Some("http://LOCALHOST:8124/base".into());
        let config = resolve(&Settings::default(), &env, &project, &user).unwrap();
        assert_eq!(
            config.bearer_token.as_deref(),
            Some("test-environment-token")
        );
    }

    #[test]
    fn redact_tokens_masks_all_nonempty_tokens() {
        assert_eq!(
            redact_tokens(
                "a secret1 b secret2 secret1",
                [Some("secret1"), None, Some(""), Some("secret2")]
            ),
            "a [REDACTED] b [REDACTED] [REDACTED]"
        );
        assert_eq!(redact_tokens("plain", [Some("")]), "plain");
        let config = Config {
            eclipse_url: "http://localhost:8124".into(),
            bearer_token: Some("tok".into()),
            connect_timeout: 1,
            operation_timeout: 1,
        };
        assert_eq!(config.redact("x tok y"), "x [REDACTED] y");
    }

    #[test]
    fn daemon_idle_timeout_defaults_and_validates() {
        assert_eq!(daemon_idle_timeout(None).unwrap(), Duration::from_secs(300));
        assert_eq!(
            daemon_idle_timeout(Some("1")).unwrap(),
            Duration::from_secs(1)
        );
        assert_eq!(
            daemon_idle_timeout(Some("86400")).unwrap(),
            Duration::from_secs(86400)
        );
        for bad in ["0", "86401", "-1", "abc", "", "1.5"] {
            let error = daemon_idle_timeout(Some(bad)).unwrap_err().to_string();
            assert!(error.contains("ECLIPSECTL_DAEMON_IDLE_TIMEOUT"), "{bad}");
        }
    }

    #[test]
    fn project_config_prefers_nested_toml_and_reloads_changes() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join(".config/eclipsectl-cli/config.toml");
        fs::create_dir_all(nested.parent().unwrap()).unwrap();
        fs::write(
            dir.path().join(".eclipsectl.toml"),
            "eclipse_url = 'http://localhost:8124'",
        )
        .unwrap();
        fs::write(&nested, "eclipse_url = 'http://localhost:8765'").unwrap();
        assert_eq!(
            read_project_settings(dir.path())
                .unwrap()
                .eclipse_url
                .as_deref(),
            Some("http://localhost:8765")
        );
        fs::write(&nested, "eclipse_url = 'http://localhost:8766'").unwrap();
        assert_eq!(
            read_project_settings(dir.path())
                .unwrap()
                .eclipse_url
                .as_deref(),
            Some("http://localhost:8766")
        );
    }

    #[test]
    fn project_config_uses_legacy_filename_only_when_nested_file_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            read_project_settings(dir.path())
                .unwrap()
                .eclipse_url
                .is_none()
        );
        fs::write(
            dir.path().join(".eclipsectl.toml"),
            "eclipse_url = 'http://localhost:8765'",
        )
        .unwrap();
        assert_eq!(
            read_project_settings(dir.path())
                .unwrap()
                .eclipse_url
                .as_deref(),
            Some("http://localhost:8765")
        );
        let nested = dir.path().join(".config/eclipsectl-cli/config.toml");
        fs::create_dir_all(nested.parent().unwrap()).unwrap();
        fs::write(&nested, "connect_timeout = 5").unwrap();
        let project = read_project_settings(dir.path()).unwrap();
        assert!(project.eclipse_url.is_none());
        assert_eq!(project.connect_timeout, Some(5));
        fs::write(&nested, "invalid TOML").unwrap();
        assert!(read_project_settings(dir.path()).is_err());
    }
}
