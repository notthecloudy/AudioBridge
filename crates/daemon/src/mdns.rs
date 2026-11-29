use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use std::net::IpAddr;

pub fn advertise(bind: IpAddr, port: u16) -> Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new().context("start mDNS daemon")?;
    let address = if bind.is_unspecified() {
        "".to_owned()
    } else {
        bind.to_string()
    };
    let info = ServiceInfo::new(
        "_audiobridge._tcp.local.",
        "AudioBridge",
        "audiobridge.local.",
        address,
        port,
        &[("path", "/pair"), ("version", "1")][..],
    )?;
    daemon
        .register(info)
        .context("register AudioBridge mDNS service")?;
    Ok(daemon)
}
