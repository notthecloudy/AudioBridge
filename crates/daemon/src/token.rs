use anyhow::{Context, Result, bail};
use rand::Rng;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{fs, path::PathBuf};

pub fn from_args() -> Result<String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "AudioBridge local audio receiver\n\nUsage: audiobridge [--static-token] [--token-file PATH] [--show-token] [--rotate-token]"
        );
        std::process::exit(0);
    }
    let static_token = args.first().is_some_and(|arg| arg == "pair")
        || args.iter().any(|arg| arg == "--static-token")
        || std::env::var("AUDIOBRIDGE_STATIC_TOKEN")
            .is_ok_and(|value| value == "1" || value == "true");
    if !static_token {
        return Ok(random());
    }
    let path = token_path(&args)?;
    if args.iter().any(|arg| arg == "--show-token") && path.exists() {
        let token = fs::read_to_string(&path)
            .with_context(|| format!("read static token file {}", path.display()))?;
        let token = token.trim().to_owned();
        if !valid(&token) {
            bail!(
                "static token file {} does not contain a valid token",
                path.display()
            );
        }
        println!("{token}");
        std::process::exit(0);
    }
    if path.exists() && !args.iter().any(|arg| arg == "--rotate-token") {
        let token = fs::read_to_string(&path)
            .with_context(|| format!("read static token file {}", path.display()))?;
        let token = token.trim().to_owned();
        if !valid(&token) {
            bail!(
                "static token file {} does not contain a valid token",
                path.display()
            );
        }
        return Ok(token);
    }
    let token = random();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create token directory {}", parent.display()))?;
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, format!("{token}\n"))
        .with_context(|| format!("write static token file {}", temporary.display()))?;
    #[cfg(unix)]
    fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("secure static token file {}", temporary.display()))?;
    fs::rename(&temporary, &path)
        .with_context(|| format!("replace static token file {}", path.display()))?;
    if args.iter().any(|arg| arg == "--rotate-token") {
        println!("{token}");
        std::process::exit(0);
    }
    Ok(token)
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
    use super::valid;

    #[test]
    fn token_validation_accepts_generated_shape() {
        assert!(valid(&"a".repeat(64)));
    }

    #[test]
    fn token_validation_rejects_short_or_non_hex_values() {
        assert!(!valid(&"a".repeat(63)));
        assert!(!valid(&format!("{}z", "a".repeat(63))));
    }
}
