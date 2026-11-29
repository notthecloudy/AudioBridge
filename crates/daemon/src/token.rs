use anyhow::{Context, Result, bail};
use rand::Rng;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

/// The token the daemon should use and whether it is backed by the token file.
pub struct TokenSource {
    pub token: String,
    pub persistent: bool,
}

/// Decode a 64-hex token. The wire protocol HMACs the decoded bytes, never the
/// hex string (§3.1).
pub fn bytes(token: &str) -> Result<[u8; 32]> {
    audiobridge_abp::crypto::token_bytes(token)
        .map_err(|error| anyhow::anyhow!("invalid token: {error}"))
}

enum Outcome {
    /// The daemon should use this token.
    Use(String),
    /// The caller asked for the token to be printed; the daemon must exit.
    Print(String),
}

pub fn from_args() -> Result<TokenSource> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "AudioBridge local audio receiver\n\nUsage: audiobridge [--static-token] [--ephemeral-token] [--token-file PATH] [--show-token] [--rotate-token]"
        );
        std::process::exit(0);
    }
    resolve_args(&args)
}

fn resolve_args(args: &[String]) -> Result<TokenSource> {
    if !uses_persistent_token(args) {
        return Ok(TokenSource {
            token: random(),
            persistent: false,
        });
    }
    let show_token = args.iter().any(|arg| arg == "--show-token");
    let rotate_token = args.iter().any(|arg| arg == "--rotate-token");
    let path = token_path(args)?;
    match resolve(&path, show_token, rotate_token)? {
        Outcome::Use(token) => Ok(TokenSource {
            token,
            persistent: true,
        }),
        Outcome::Print(token) => {
            println!("{token}");
            std::process::exit(0);
        }
    }
}

/// Persistent storage is the default so the printed pairing link keeps working
/// after a restart. `--ephemeral-token` restores the old unpersisted behavior;
/// the `pair` subcommand and the token-printing flags always persist.
fn uses_persistent_token(args: &[String]) -> bool {
    let ephemeral = args.iter().any(|arg| arg == "--ephemeral-token");
    let persistent_hint = args.first().is_some_and(|arg| arg == "pair")
        || args
            .iter()
            .any(|arg| arg == "--static-token" || arg == "--show-token" || arg == "--rotate-token");
    !ephemeral || persistent_hint
}

fn resolve(path: &Path, show_token: bool, rotate_token: bool) -> Result<Outcome> {
    if path.exists() && !rotate_token {
        let token = read_token(path)?;
        return Ok(if show_token {
            Outcome::Print(token)
        } else {
            Outcome::Use(token)
        });
    }
    let token = random();
    write_token(path, &token)?;
    Ok(if show_token || rotate_token {
        Outcome::Print(token)
    } else {
        Outcome::Use(token)
    })
}

fn read_token(path: &Path) -> Result<String> {
    let token = fs::read_to_string(path)
        .with_context(|| format!("read static token file {}", path.display()))?;
    let token = token.trim().to_owned();
    if !valid(&token) {
        bail!(
            "static token file {} does not contain a valid token",
            path.display()
        );
    }
    Ok(token)
}

fn write_token(path: &Path, token: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create token directory {}", parent.display()))?;
    }
    // Create the file with restrictive permissions from the start, then rename
    // it into place so the token is never readable by other users.
    let temporary = path.with_extension(format!("tmp{}", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .with_context(|| format!("create static token file {}", temporary.display()))?;
    file.write_all(format!("{token}\n").as_bytes())
        .with_context(|| format!("write static token file {}", temporary.display()))?;
    file.sync_all()
        .with_context(|| format!("flush static token file {}", temporary.display()))?;
    drop(file);
    fs::rename(&temporary, path)
        .with_context(|| format!("replace static token file {}", path.display()))?;
    Ok(())
}

fn random() -> String {
    let mut rng = rand::rng();
    (0..64)
        .map(|_| format!("{:x}", rng.random_range(0..16)))
        .collect()
}

fn token_path(args: &[String]) -> Result<PathBuf> {
    if let Some(index) = args.iter().position(|arg| arg == "--token-file") {
        let value = args
            .get(index + 1)
            .context("--token-file requires a path")?;
        return Ok(PathBuf::from(value));
    }
    if let Some(value) = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--token-file="))
    {
        return Ok(PathBuf::from(value));
    }
    if let Some(value) = std::env::var_os("AUDIOBRIDGE_TOKEN_FILE") {
        return Ok(PathBuf::from(value));
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .context("HOME or USERPROFILE is required for the default static token path")?;
    Ok(PathBuf::from(home).join(if cfg!(windows) {
        "AppData/Roaming/audiobridge/token"
    } else {
        ".config/audiobridge/token"
    }))
}

fn valid(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::{Outcome, bytes, resolve, resolve_args, uses_persistent_token, valid, write_token};
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "audiobridge-token-{label}-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ))
    }

    fn args_for(path: &Path) -> Vec<String> {
        vec![
            "--token-file".to_owned(),
            path.to_string_lossy().into_owned(),
        ]
    }

    #[test]
    fn token_bytes_decodes_the_hex_token() {
        let decoded =
            bytes("00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff").unwrap();
        assert_eq!(decoded[0], 0x00);
        assert_eq!(decoded[1], 0x11);
        assert_eq!(decoded[31], 0xff);
        assert!(bytes(&"a".repeat(63)).is_err());
        assert!(bytes(&format!("{}z", "a".repeat(63))).is_err());
    }

    #[test]
    fn token_validation_accepts_generated_shape() {
        assert!(valid(&"a".repeat(64)));
    }

    #[test]
    fn token_validation_rejects_short_or_non_hex_values() {
        assert!(!valid(&"a".repeat(63)));
        assert!(!valid(&format!("{}z", "a".repeat(63))));
    }

    #[test]
    fn default_startup_persists_a_new_token() {
        let path = temp_path("persist");
        let source = resolve_args(&args_for(&path)).unwrap();
        assert!(source.persistent);
        assert!(valid(&source.token));
        assert_eq!(fs::read_to_string(&path).unwrap().trim(), source.token);

        let again = resolve_args(&args_for(&path)).unwrap();
        assert!(again.persistent);
        assert_eq!(again.token, source.token);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn ephemeral_flag_writes_nothing() {
        let path = temp_path("ephemeral");
        let mut args = vec!["--ephemeral-token".to_owned()];
        args.extend(args_for(&path));
        let source = resolve_args(&args).unwrap();
        assert!(!source.persistent);
        assert!(valid(&source.token));
        assert!(!path.exists());
    }

    #[test]
    fn persistence_hints_override_the_ephemeral_flag() {
        assert!(!uses_persistent_token(&["--ephemeral-token".into()]));
        assert!(uses_persistent_token(&[]));
        assert!(uses_persistent_token(&[
            "--ephemeral-token".into(),
            "--show-token".into()
        ]));
        assert!(uses_persistent_token(&[
            "pair".into(),
            "--ephemeral-token".into()
        ]));
    }

    #[test]
    fn show_token_creates_and_prints_on_fresh_install() {
        let path = temp_path("fresh");
        match resolve(&path, true, false).unwrap() {
            Outcome::Print(token) => {
                assert!(valid(&token));
                assert_eq!(fs::read_to_string(&path).unwrap().trim(), token);
            }
            Outcome::Use(_) => panic!("fresh --show-token must print and exit"),
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn show_token_reuses_existing_token() {
        let path = temp_path("existing");
        let token = "a".repeat(64);
        write_token(&path, &token).unwrap();
        match resolve(&path, true, false).unwrap() {
            Outcome::Print(printed) => assert_eq!(printed, token),
            Outcome::Use(_) => panic!("existing --show-token must print and exit"),
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn pair_command_reuses_the_stored_token() {
        let path = temp_path("pair");
        let token = "c".repeat(64);
        write_token(&path, &token).unwrap();
        let mut args = vec!["pair".to_owned()];
        args.extend(args_for(&path));
        let source = resolve_args(&args).unwrap();
        assert!(source.persistent);
        assert_eq!(source.token, token);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn normal_startup_reuses_the_stored_token() {
        let path = temp_path("reuse");
        let token = "b".repeat(64);
        write_token(&path, &token).unwrap();
        match resolve(&path, false, false).unwrap() {
            Outcome::Use(stored) => assert_eq!(stored, token),
            Outcome::Print(_) => panic!("daemon startup must not print"),
        }
        let _ = fs::remove_file(&path);
    }
}
