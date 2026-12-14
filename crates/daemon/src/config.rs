use anyhow::{Context, Result, bail};
use audiobridge_core::LatencyMode;
use serde::Deserialize;
use std::{fs, net::IpAddr, path::PathBuf};

/// Default ABP/1 UDP audio port (§0).
pub const DEFAULT_AUDIO_PORT: u16 = 47832;

#[derive(Debug, Clone, Deserialize)]
struct FileConfig {
    bind: Option<String>,
    port: Option<u16>,
    mode: Option<String>,
    source_node: Option<u32>,
    mdns: Option<bool>,
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
    audio: Option<bool>,
    audio_port: Option<u16>,
    no_auth: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: IpAddr,
    pub port: u16,
    pub mode: LatencyMode,
    pub source_node: Option<u32>,
    pub mdns: bool,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    /// ABP/1 UDP audio transport.
    pub audio: bool,
    pub audio_port: u16,
    /// `--no-auth`: any LAN client may use protected routes without a token.
    pub no_auth: bool,
}

impl Config {
    pub fn from_args() -> Result<Self> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.iter().any(|arg| arg == "--help" || arg == "-h") {
            println!(
                "AudioBridge local audio receiver\n\nUsage: audiobridge [--config PATH] [--static-token] [--ephemeral-token] [--token-file PATH] [--show-token] [--rotate-token] [--bind IP] [--port PORT] [--mode low|balanced|music] [--source-node ID] [--mdns] [--audio-port PORT] [--no-audio] [--no-auth] [--tls-cert PATH --tls-key PATH]"
            );

            std::process::exit(0);
        }
        let file = load_file(config_path(&args)?)?;
        let no_auth = parse_no_auth(
            &args,
            std::env::var("AUDIOBRIDGE_NO_AUTH").ok().as_deref(),
            &file,
        );
        let audio = parse_audio(&args, &file);
        let audio_port = parse_audio_port(&args, &file);
        let bind = value(&args, "--bind")
            .or_else(|| std::env::var("AUDIOBRIDGE_BIND").ok())
            .or(file.bind)
            .unwrap_or_else(|| "0.0.0.0".to_owned())
            .parse()
            .context("parse bind address")?;
        let port = value(&args, "--port")
            .or_else(|| std::env::var("AUDIOBRIDGE_PORT").ok())
            .and_then(|value| value.parse().ok())
            .or(file.port)
            .unwrap_or(8765);
        let mode = value(&args, "--mode")
            .or_else(|| std::env::var("AUDIOBRIDGE_MODE").ok())
            .or(file.mode)
            .unwrap_or_else(|| "balanced".to_owned());
        let mode = parse_mode(&mode)?;
        let source_node = value(&args, "--source-node")
            .or_else(|| std::env::var("AUDIOBRIDGE_SOURCE_NODE").ok())
            .map(|value| value.parse().context("parse source node id"))
            .transpose()?
            .or(file.source_node);
        let mdns = args.iter().any(|arg| arg == "--mdns")
            || std::env::var("AUDIOBRIDGE_MDNS").is_ok_and(|v| v == "1" || v == "true")
            || file.mdns.unwrap_or(false);
        let tls_cert = value_path(&args, "--tls-cert")
            .or_else(|| std::env::var_os("AUDIOBRIDGE_TLS_CERT").map(PathBuf::from))
            .or(file.tls_cert);
        let tls_key = value_path(&args, "--tls-key")
            .or_else(|| std::env::var_os("AUDIOBRIDGE_TLS_KEY").map(PathBuf::from))
            .or(file.tls_key);
        if tls_cert.is_some() != tls_key.is_some() {
            bail!("--tls-cert and --tls-key must be provided together");
        }
        Ok(Self {
            bind,
            port,
            mode,
            source_node,
            mdns,
            tls_cert,
            tls_key,
            audio,
            audio_port,
            no_auth,
        })
    }
}

/// No-auth is off by default; `--no-auth`, `AUDIOBRIDGE_NO_AUTH=1|true|yes`
/// (case-insensitive), or `no_auth = true` in the config file enables it.
fn parse_no_auth(args: &[String], env: Option<&str>, file: &FileConfig) -> bool {
    args.iter().any(|arg| arg == "--no-auth")
        || env.is_some_and(|value| {
            matches!(value.to_ascii_lowercase().as_str(), "1" | "true" | "yes")
        })
        || file.no_auth.unwrap_or(false)
}

/// ABP/1 is on by default; `--no-audio` or `audio = false` disables it.
fn parse_audio(args: &[String], file: &FileConfig) -> bool {
    if args.iter().any(|arg| arg == "--no-audio") {
        return false;
    }
    file.audio.unwrap_or(true)
}

fn parse_audio_port(args: &[String], file: &FileConfig) -> u16 {
    value(args, "--audio-port")
        .or_else(|| std::env::var("AUDIOBRIDGE_AUDIO_PORT").ok())
        .and_then(|value| value.parse().ok())
        .or(file.audio_port)
        .unwrap_or(DEFAULT_AUDIO_PORT)
}

fn config_path(args: &[String]) -> Result<PathBuf> {
    if let Some(path) = value_path(args, "--config") {
        return Ok(path);
    }
    if let Some(path) = std::env::var_os("AUDIOBRIDGE_CONFIG") {
        return Ok(PathBuf::from(path));
    }
    let home = home_dir().context("HOME or USERPROFILE is required for the default config path")?;
    Ok(PathBuf::from(home).join(if cfg!(windows) {
        "AppData/Roaming/audiobridge/config.toml"
    } else {
        ".config/audiobridge/config.toml"
    }))
}

fn home_dir() -> Option<std::ffi::OsString> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
}

fn load_file(path: PathBuf) -> Result<FileConfig> {
    if !path.exists() {
        return Ok(FileConfig {
            bind: None,
            port: None,
            mode: None,
            source_node: None,
            mdns: None,
            tls_cert: None,
            tls_key: None,
            audio: None,
            audio_port: None,
            no_auth: None,
        });
    }
    let text =
        fs::read_to_string(&path).with_context(|| format!("read config {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parse config {}", path.display()))
}

fn parse_mode(value: &str) -> Result<LatencyMode> {
    match value.to_ascii_lowercase().as_str() {
        "low" | "game" => Ok(LatencyMode::Low),
        "balanced" => Ok(LatencyMode::Balanced),
        "music" => Ok(LatencyMode::Music),
        _ => bail!("mode must be low, balanced, or music"),
    }
}

fn value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1).cloned())
        .or_else(|| {
            args.iter()
                .find_map(|arg| arg.strip_prefix(&format!("{name}=")).map(str::to_owned))
        })
}

fn value_path(args: &[String], name: &str) -> Option<PathBuf> {
    value(args, name).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_AUDIO_PORT, FileConfig, parse_audio, parse_audio_port, parse_mode, parse_no_auth,
        value,
    };
    use audiobridge_core::LatencyMode;

    fn file(audio: Option<bool>, audio_port: Option<u16>) -> FileConfig {
        FileConfig {
            bind: None,
            port: None,
            mode: None,
            source_node: None,
            mdns: None,
            tls_cert: None,
            tls_key: None,
            audio,
            audio_port,
            no_auth: None,
        }
    }

    #[test]
    fn reads_both_argument_forms() {
        assert_eq!(
            value(&["--port".into(), "9000".into()], "--port"),
            Some("9000".into())
        );
        assert_eq!(
            value(&["--port=9000".into()], "--port"),
            Some("9000".into())
        );
    }

    #[test]
    fn parses_named_modes() {
        assert_eq!(parse_mode("game").unwrap(), LatencyMode::Low);
        assert!(parse_mode("unknown").is_err());
    }

    #[test]
    fn no_auth_defaults_off_and_flag_env_or_file_enable_it() {
        let mut file = file(None, None);
        assert!(!parse_no_auth(&[], None, &file));
        assert!(!parse_no_auth(&[], Some("0"), &file));
        assert!(!parse_no_auth(&[], Some("false"), &file));
        assert!(parse_no_auth(&["--no-auth".into()], None, &file));
        assert!(parse_no_auth(&[], Some("1"), &file));
        assert!(parse_no_auth(&[], Some("TRUE"), &file));
        assert!(parse_no_auth(&[], Some("Yes"), &file));
        file.no_auth = Some(true);
        assert!(parse_no_auth(&[], None, &file));
        file.no_auth = Some(false);
        assert!(!parse_no_auth(&[], None, &file));
    }

    #[test]
    fn audio_defaults_on_and_no_audio_disables_it() {
        assert!(parse_audio(&[], &file(None, None)));
        assert!(parse_audio(&[], &file(Some(true), None)));
        assert!(!parse_audio(&["--no-audio".into()], &file(None, None)));
        assert!(!parse_audio(
            &["--no-audio".into()],
            &file(Some(true), None)
        ));
        assert!(!parse_audio(&[], &file(Some(false), None)));
    }

    #[test]
    fn audio_port_defaults_and_precedence() {
        assert_eq!(DEFAULT_AUDIO_PORT, 47832);
        assert_eq!(
            parse_audio_port(&["--audio-port".into(), "5000".into()], &file(None, None)),
            5000
        );
        assert_eq!(
            parse_audio_port(&["--audio-port=5001".into()], &file(None, Some(6000))),
            5001
        );
        assert_eq!(parse_audio_port(&[], &file(None, Some(6000))), 6000);
        assert_eq!(parse_audio_port(&[], &file(None, None)), DEFAULT_AUDIO_PORT);
    }
}
