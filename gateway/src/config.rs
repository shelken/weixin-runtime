use anyhow::{bail, Context, Result};
use std::env;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub token: String,
    pub bind_addr: String,
    pub http_port: u16,
    pub https_port: Option<u16>,
    pub upstream_addr: String,
    pub subfolder: String,
    pub wx_bin: String,
    pub skill_file: PathBuf,
    pub files_dir: PathBuf,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub disable_basic_auth: bool,
}

impl GatewayConfig {
    pub fn from_env() -> Result<Self> {
        let token = resolve_token()?;
        let bind_addr = env::var("GATEWAY_BIND_ADDR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "0.0.0.0".to_string());

        let http_port = parse_port_env(
            &["GATEWAY_HTTP_PORT", "SELKIES_PORT", "CUSTOM_PORT"],
            Some(3000),
        )?
        .unwrap_or(3000);

        let https_port = parse_port_env(
            &["GATEWAY_HTTPS_PORT", "SELKIES_HTTPS_PORT", "CUSTOM_HTTPS_PORT"],
            Some(3001),
        )?;

        let internal_port = parse_port_env(&["SELKIES_INTERNAL_PORT"], Some(18080))?
            .unwrap_or(18080);
        let upstream_addr = env::var("SELKIES_UPSTREAM_ADDR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("127.0.0.1:{internal_port}"));

        let raw_subfolder = env::var("SELKIES_SUBFOLDER")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| env::var("SUBFOLDER").ok().filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| "/".to_string());
        let subfolder = normalize_subfolder(&raw_subfolder);

        let wx_bin = env::var("WX_BIN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "wx".to_string());

        let skill_file = env::var("SKILL_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/etc/weixin-runtime/SKILL.md"));

        let files_dir = env::var("SELKIES_FILE_MANAGER_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                env::var("FILE_MANAGER_PATH")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/config/files"));

        let tls_cert = env::var("GATEWAY_HTTPS_CERT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                env::var("SELKIES_HTTPS_CERT")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .map(PathBuf::from);
        let tls_key = env::var("GATEWAY_HTTPS_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                env::var("SELKIES_HTTPS_KEY")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .map(PathBuf::from);

        let disable_basic_auth = parse_bool_env("GATEWAY_DISABLE_BASIC_AUTH", false)?;

        Ok(Self {
            token,
            bind_addr,
            http_port,
            https_port,
            upstream_addr,
            subfolder,
            wx_bin,
            skill_file,
            files_dir,
            tls_cert,
            tls_key,
            disable_basic_auth,
        })
    }

    pub fn upstream_base_url(&self) -> String {
        format!("http://{}", self.upstream_addr)
    }
}

pub fn normalize_subfolder(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("/{trimmed}")
    }
}

fn parse_bool_env(key: &str, default: bool) -> Result<bool> {
    match env::var(key) {
        Ok(val) => parse_bool_str(key, &val, default),
        Err(env::VarError::NotPresent) => Ok(default),
        Err(err) => Err(err).with_context(|| format!("Failed to read {key}")),
    }
}

fn parse_bool_str(key: &str, raw: &str, default: bool) -> Result<bool> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(default);
    }
    if trimmed.eq_ignore_ascii_case("true") || trimmed == "1" {
        Ok(true)
    } else if trimmed.eq_ignore_ascii_case("false") || trimmed == "0" {
        Ok(false)
    } else {
        bail!("Invalid boolean in {key}={trimmed:?} (expected true/false/1/0)")
    }
}

fn parse_port_env(keys: &[&str], default: Option<u16>) -> Result<Option<u16>> {
    for key in keys {
        if let Ok(val) = env::var(key) {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                continue;
            }
            let port: u16 = trimmed
                .parse()
                .with_context(|| format!("Invalid port in {key}={trimmed:?}"))?;
            return Ok(if port == 0 { None } else { Some(port) });
        }
    }
    Ok(default)
}

fn resolve_token() -> Result<String> {
    // Direct env var priority: TOKEN -> PASSWORD -> SELKIES_BASIC_AUTH_PASSWORD
    for key in ["TOKEN", "PASSWORD", "SELKIES_BASIC_AUTH_PASSWORD"] {
        if let Ok(val) = env::var(key) {
            let trimmed = val.trim_end_matches(['\r', '\n']);
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
    }
    // File-based secrets: TOKEN_FILE -> FILE__TOKEN -> SELKIES_BASIC_AUTH_PASSWORD_FILE -> FILE__PASSWORD
    for key in [
        "TOKEN_FILE",
        "FILE__TOKEN",
        "SELKIES_BASIC_AUTH_PASSWORD_FILE",
        "FILE__PASSWORD",
    ] {
        if let Ok(path) = env::var(key) {
            let path = path.trim();
            if path.is_empty() {
                continue;
            }
            let content = std::fs::read_to_string(path)
                .with_context(|| format!("Cannot read token file {key}={path}"))?;
            let trimmed = content.trim_end_matches(['\r', '\n']);
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
            bail!("Token file {key}={path} is empty");
        }
    }
    let default_token_file = PathBuf::from("/config/token");
    if default_token_file.is_file() {
        let content = std::fs::read_to_string(&default_token_file)
            .with_context(|| format!("Cannot read {}", default_token_file.display()))?;
        let trimmed = content.trim_end_matches(['\r', '\n']);
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    bail!("No token configured. Start via container entrypoint to auto-generate /config/token, or set TOKEN / TOKEN_FILE.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_subfolder_handles_variants() {
        assert_eq!(normalize_subfolder("/"), "");
        assert_eq!(normalize_subfolder(""), "");
        assert_eq!(normalize_subfolder("wechat"), "/wechat");
        assert_eq!(normalize_subfolder("/wechat/"), "/wechat");
        assert_eq!(normalize_subfolder("a/b/"), "/a/b");
    }

    #[test]
    fn parse_bool_str_handles_valid_and_invalid_values() {
        assert!(parse_bool_str("GATEWAY_DISABLE_BASIC_AUTH", "true", false).unwrap());
        assert!(parse_bool_str("GATEWAY_DISABLE_BASIC_AUTH", "TRUE", false).unwrap());
        assert!(parse_bool_str("GATEWAY_DISABLE_BASIC_AUTH", " 1 ", false).unwrap());
        assert!(!parse_bool_str("GATEWAY_DISABLE_BASIC_AUTH", "false", true).unwrap());
        assert!(!parse_bool_str("GATEWAY_DISABLE_BASIC_AUTH", "0", true).unwrap());
        assert!(!parse_bool_str("GATEWAY_DISABLE_BASIC_AUTH", "", false).unwrap());
        assert!(parse_bool_str("GATEWAY_DISABLE_BASIC_AUTH", "   ", true).unwrap());
        assert!(parse_bool_str("GATEWAY_DISABLE_BASIC_AUTH", "yes", false).is_err());
    }
}
