use anyhow::{Context, Result};
use qrcode::{QrCode, render::svg};

pub fn qr_svg(pairing_url: &str) -> Result<String> {
    let code = QrCode::new(pairing_url.as_bytes()).context("create pairing QR code")?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(320, 320)
        .dark_color(svg::Color("#111111"))
        .light_color(svg::Color("#ffffff"))
        .build())
}

/// `audiobridge://pair?v=1&host=…&audio=…&control=…&tls=…&token=…` (§6.1).
/// The host must already be validated with [`valid_abp_host`]; the token is
/// emitted lowercase.
pub fn abp_uri(host: &str, audio_port: u16, control_port: u16, token: &str, tls: bool) -> String {
    format!(
        "audiobridge://pair?v=1&host={host}&audio={audio_port}&control={control_port}&tls={}&token={}",
        u8::from(tls),
        token.to_ascii_lowercase()
    )
}

/// ABP URI for a port that is already known. `audio_port == 0` means the
/// daemon will pick an ephemeral port at startup, so no valid URI exists yet.
pub fn abp_uri_for_port(
    host: &str,
    audio_port: u16,
    control_port: u16,
    token: &str,
    tls: bool,
) -> Option<String> {
    (audio_port != 0).then(|| abp_uri(host, audio_port, control_port, token, tls))
}

/// §6.1 host rules: 1..255 chars `[A-Za-z0-9.-]`, no leading/trailing `.` or
/// `-`. IPv6 is manual-entry only in v1, so it is not emitted in a QR.
pub fn valid_abp_host(host: &str) -> bool {
    let bytes = host.as_bytes();
    if bytes.is_empty() || bytes.len() > 255 {
        return false;
    }
    if !bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
    {
        return false;
    }
    let first = bytes[0];
    let last = bytes[bytes.len() - 1];
    !matches!(first, b'.' | b'-') && !matches!(last, b'.' | b'-')
}

/// Pairing page. The browser URL/QR is unchanged; when an ABP URI is provided,
/// a second QR labeled for the native app is rendered below it, with an
/// optional link to the standalone ABP QR endpoint.
pub fn page(pairing_url: &str, abp_uri: Option<&str>, ios_qr: Option<&str>) -> Result<String> {
    let qr = qr_svg(pairing_url)?;
    let pairing_url = escape_html(pairing_url);
    let native = match abp_uri {
        Some(uri) => {
            let native_qr = qr_svg(uri)?;
            let uri = escape_html(uri);
            let link = ios_qr
                .map(|url| {
                    format!(
                        "<p><a href=\"{}\">iPhone app QR only</a></p>",
                        escape_html(url)
                    )
                })
                .unwrap_or_default();
            format!(
                "<h2>iPhone app</h2><p>Scan this code in the native AudioBridge app.</p>{native_qr}<p><code>{uri}</code></p>{link}"
            )
        }
        None => String::new(),
    };
    Ok(format!(
        "<!doctype html><meta name=viewport content='width=device-width,initial-scale=1'><title>AudioBridge pairing</title><style>body{{font:16px system-ui;text-align:center;background:#0d0e12;color:#fff;padding:2rem}}img,svg{{background:#fff;padding:1rem;border-radius:1rem;max-width:80vw}}code{{overflow-wrap:anywhere}}</style><h1>AudioBridge</h1><h2>Browser</h2><p>Scan this code on your phone.</p>{qr}<p><code>{pairing_url}</code></p>{native}"
    ))
}

fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::{abp_uri, abp_uri_for_port, page, valid_abp_host};

    #[test]
    fn pairing_page_contains_generated_qr_markup() {
        let html = page("http://bridge.local:8765/?token=abc", None, None).unwrap();
        assert!(html.contains("<svg"));
        assert!(html.contains("bridge.local"));
    }

    #[test]
    fn pairing_page_escapes_host_markup() {
        let html = page(
            "http://evil<script>alert(1)</script>/?token=abc",
            None,
            None,
        )
        .unwrap();
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn abp_uri_matches_the_schema_and_order() {
        let token = "AABBCCDDEEFF00112233445566778899AABBCCDDEEFF00112233445566778899";
        assert_eq!(
            abp_uri("192.168.1.10", 47832, 8765, token, false),
            "audiobridge://pair?v=1&host=192.168.1.10&audio=47832&control=8765&tls=0&token=aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899"
        );
        assert_eq!(
            abp_uri("bridge.local", 5000, 443, "aa", true),
            "audiobridge://pair?v=1&host=bridge.local&audio=5000&control=443&tls=1&token=aa"
        );
    }

    #[test]
    fn abp_host_rules_reject_ipv6_and_markup() {
        assert!(valid_abp_host("192.168.1.10"));
        assert!(valid_abp_host("bridge.local"));
        assert!(valid_abp_host("a-b.c"));
        assert!(!valid_abp_host(""));
        assert!(!valid_abp_host("-bridge.local"));
        assert!(!valid_abp_host("bridge.local."));
        assert!(!valid_abp_host("::1"));
        assert!(!valid_abp_host("evil<script>"));
        assert!(!valid_abp_host(&"a".repeat(256)));
    }

    #[test]
    fn abp_uri_requires_a_known_audio_port() {
        assert!(abp_uri_for_port("bridge.local", 0, 8765, "aa", false).is_none());
        assert_eq!(
            abp_uri_for_port("bridge.local", 47832, 8765, "aa", false).as_deref(),
            Some(
                "audiobridge://pair?v=1&host=bridge.local&audio=47832&control=8765&tls=0&token=aa"
            )
        );
    }

    #[test]
    fn pairing_page_renders_a_second_qr_for_the_native_app() {
        let html = page(
            "http://bridge.local:8765/?token=abc",
            Some(
                "audiobridge://pair?v=1&host=bridge.local&audio=47832&control=8765&tls=0&token=abc",
            ),
            Some("/pair/ios.svg?token=abc"),
        )
        .unwrap();
        assert_eq!(html.matches("<svg").count(), 2);
        assert!(html.contains("Browser"));
        assert!(html.contains("iPhone app"));
        assert!(html.contains("audiobridge://pair"));
        assert!(html.contains("href=\"/pair/ios.svg?token=abc\""));
    }
}
