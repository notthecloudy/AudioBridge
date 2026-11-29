#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct AudioSource {
    pub id: u32,
    pub name: String,
    pub media_class: String,
    pub application: Option<String>,
}

#[cfg(target_os = "linux")]
pub fn list() -> Result<Vec<AudioSource>> {
    let output = std::process::Command::new("pw-dump")
        .output()
        .context("run pw-dump; install PipeWire utilities")?;
    if !output.status.success() {
        anyhow::bail!("pw-dump exited with {}", output.status);
    }
    let objects: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("parse pw-dump JSON")?;
    let Some(objects) = objects.as_array() else {
        anyhow::bail!("pw-dump returned a non-array document");
    };
    let mut sources = Vec::new();
    for object in objects {
        if object.get("type").and_then(|value| value.as_str()) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let Some(id) = object.get("id").and_then(|value| value.as_u64()) else {
            continue;
        };
        let props = object
            .get("info")
            .and_then(|value| value.get("props"))
            .and_then(|value| value.as_object());
        let Some(props) = props else { continue };
        let Some(media_class) = props.get("media.class").and_then(|value| value.as_str()) else {
            continue;
        };
        if !(media_class.starts_with("Audio/") || media_class.starts_with("Stream/Input/Audio")) {
            continue;
        }
        let name = props
            .get("node.description")
            .or_else(|| props.get("node.name"))
            .and_then(|value| value.as_str())
            .unwrap_or("Unnamed audio node")
            .to_owned();
        sources.push(AudioSource {
            id: id as u32,
            name,
            media_class: media_class.to_owned(),
            application: props
                .get("application.name")
                .and_then(|value| value.as_str())
                .map(str::to_owned),
        });
    }
    sources.sort_by_key(|source| source.id);
    Ok(sources)
}

#[cfg(not(target_os = "linux"))]
pub fn list() -> Result<Vec<AudioSource>> {
    Ok(Vec::new())
}
