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

pub fn page(pairing_url: &str) -> Result<String> {
    let qr = qr_svg(pairing_url)?;
    Ok(format!(
        "<!doctype html><meta name=viewport content='width=device-width,initial-scale=1'><title>AudioBridge pairing</title><style>body{{font:16px system-ui;text-align:center;background:#0d0e12;color:#fff;padding:2rem}}img,svg{{background:#fff;padding:1rem;border-radius:1rem;max-width:80vw}}code{{overflow-wrap:anywhere}}</style><h1>AudioBridge</h1><p>Scan this code on your phone.</p>{qr}<p><code>{pairing_url}</code></p>"
    ))
}

#[cfg(test)]
mod tests {
    use super::page;

    #[test]
    fn pairing_page_contains_generated_qr_markup() {
        let html = page("http://bridge.local:8765/?token=abc").unwrap();
        assert!(html.contains("<svg"));
        assert!(html.contains("bridge.local"));
    }
}
