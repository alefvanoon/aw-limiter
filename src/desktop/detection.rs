use std::{collections::HashMap, env, path::PathBuf, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{
    desktop::{backend::DesktopBackend, backends::i3_sway::I3SwayBackend},
    error::{Error, Result},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Auto,
    I3,
    Sway,
    X11,
    Kde,
    Gnome,
    Hyprland,
}

impl BackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::I3 => "i3",
            Self::Sway => "sway",
            Self::X11 => "x11",
            Self::Kde => "kde",
            Self::Gnome => "gnome",
            Self::Hyprland => "hyprland",
        }
    }
}

impl FromStr for BackendKind {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value.to_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "i3" => Ok(Self::I3),
            "sway" => Ok(Self::Sway),
            "x11" => Ok(Self::X11),
            "kde" => Ok(Self::Kde),
            "gnome" => Ok(Self::Gnome),
            "hyprland" => Ok(Self::Hyprland),
            _ => Err(Error::Config(format!("unknown backend `{value}`"))),
        }
    }
}

#[derive(Clone, Debug)]
pub struct DetectionOptions {
    pub requested: BackendKind,
    pub environment: HashMap<String, String>,
}

impl DetectionOptions {
    pub fn current(requested: BackendKind) -> Self {
        Self {
            requested,
            environment: env::vars().collect(),
        }
    }
}

pub fn candidates_for_environment(environment: &HashMap<String, String>) -> Vec<BackendKind> {
    let mut candidates = Vec::new();
    let session_type = env_value(environment, "XDG_SESSION_TYPE").to_lowercase();
    let current_desktop = [
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_DESKTOP",
        "DESKTOP_SESSION",
    ]
    .into_iter()
    .map(|key| env_value(environment, key).to_lowercase())
    .collect::<Vec<_>>()
    .join(":");

    if present(environment, "HYPRLAND_INSTANCE_SIGNATURE") {
        candidates.push(BackendKind::Hyprland);
    }
    if present(environment, "SWAYSOCK") {
        candidates.push(BackendKind::Sway);
    }
    if present(environment, "I3SOCK") {
        candidates.push(BackendKind::I3);
    }
    if current_desktop
        .split([':', ';'])
        .any(|name| name.contains("kde"))
    {
        candidates.push(BackendKind::Kde);
    }
    if current_desktop
        .split([':', ';'])
        .any(|name| name.contains("gnome"))
    {
        candidates.push(BackendKind::Gnome);
    }
    let has_wayland = session_type == "wayland" || present(environment, "WAYLAND_DISPLAY");
    if !has_wayland && (session_type == "x11" || present(environment, "DISPLAY")) {
        candidates.push(BackendKind::X11);
    }
    candidates.dedup();
    candidates
}

pub async fn detect_backend(
    options: DetectionOptions,
) -> Result<(BackendKind, Box<dyn DesktopBackend>)> {
    let candidates = if options.requested == BackendKind::Auto {
        candidates_for_environment(&options.environment)
    } else {
        vec![options.requested]
    };
    if candidates.is_empty() {
        return Err(Error::UnsupportedDesktop(
            "no supported desktop IPC or display connection was detected".into(),
        ));
    }
    let mut failures = Vec::new();
    for candidate in candidates {
        match connect_candidate(candidate, &options.environment, options.requested).await {
            Ok((kind, backend)) => return Ok((kind, backend)),
            Err(error) => failures.push(format!("{}: {error}", candidate.as_str())),
        }
    }
    Err(Error::BackendUnavailable(failures.join("; ")))
}

async fn connect_candidate(
    candidate: BackendKind,
    environment: &HashMap<String, String>,
    requested: BackendKind,
) -> Result<(BackendKind, Box<dyn DesktopBackend>)> {
    match candidate {
        BackendKind::I3 | BackendKind::Sway => {
            let socket = if candidate == BackendKind::Sway {
                environment
                    .get("SWAYSOCK")
                    .or_else(|| environment.get("I3SOCK"))
            } else {
                environment
                    .get("I3SOCK")
                    .or_else(|| environment.get("SWAYSOCK"))
            }
            .ok_or_else(|| {
                Error::BackendUnavailable("i3/Sway IPC socket path is missing".into())
            })?;
            let expected = if requested == BackendKind::Auto {
                BackendKind::Auto
            } else {
                requested
            };
            let backend = I3SwayBackend::connect(PathBuf::from(socket), expected).await?;
            let kind = backend.kind();
            Ok((kind, Box::new(backend)))
        }
        BackendKind::Auto => Err(Error::Config("auto is not a connectable backend".into())),
        _ => Err(Error::BackendUnavailable(format!(
            "{} backend is not initialized yet",
            candidate.as_str()
        ))),
    }
}

fn env_value(environment: &HashMap<String, String>, key: &str) -> String {
    environment.get(key).cloned().unwrap_or_default()
}

fn present(environment: &HashMap<String, String>, key: &str) -> bool {
    environment
        .get(key)
        .is_some_and(|value| !value.trim().is_empty())
}
