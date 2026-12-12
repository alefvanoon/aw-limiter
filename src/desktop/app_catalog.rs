use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::desktop::model::Window;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DiscoveredApplication {
    pub key: String,
    pub name: String,
    pub aliases: Vec<String>,
    #[serde(skip)]
    pub icon_path: Option<PathBuf>,
    pub installed: bool,
    pub running: bool,
    pub ambiguous: bool,
    pub ambiguous_aliases: Vec<String>,
}

#[derive(Default)]
struct DesktopEntry {
    name: Option<String>,
    icon: Option<String>,
    startup_wm_class: Option<String>,
    executable: Option<String>,
}

pub fn discover_applications(windows: &[Window]) -> Vec<DiscoveredApplication> {
    InstalledApplications::discover().with_windows(windows)
}

/// `data_directories` are XDG data roots (for example `~/.local/share`), not
/// their `applications` subdirectories. Earlier paths have higher priority.
pub fn discover_applications_from(
    data_directories: &[PathBuf],
    windows: &[Window],
) -> Vec<DiscoveredApplication> {
    InstalledApplications::from_directories(data_directories).with_windows(windows)
}

/// Launcher and icon data is stable between catalog refreshes. Window events
/// can update running state and aliases without touching the filesystem.
#[derive(Default)]
pub struct InstalledApplications {
    applications: BTreeMap<String, DiscoveredApplication>,
    aliases: BTreeMap<String, BTreeSet<String>>,
}

impl InstalledApplications {
    pub fn discover() -> Self {
        Self::from_directories(&xdg_data_directories())
    }

    fn from_directories(data_directories: &[PathBuf]) -> Self {
        let icon_themes = icon_theme_order(data_directories, current_icon_theme().as_deref());
        let mut installed = BTreeMap::<String, DiscoveredApplication>::new();
        let mut seen_ids = BTreeSet::new();
        for data_directory in data_directories {
            let application_directory = data_directory.join("applications");
            let mut files = Vec::new();
            collect_desktop_files(&application_directory, &mut files);
            files.sort();
            for path in files {
                let Ok(relative) = path.strip_prefix(&application_directory) else {
                    continue;
                };
                let Some(file_id) = desktop_file_id(relative) else {
                    continue;
                };
                let key = file_id.trim_end_matches(".desktop").to_owned();
                if !seen_ids.insert(normalize(&key)) {
                    continue;
                }
                let Some(entry) = read_desktop_entry(&path) else {
                    continue;
                };
                let name = entry
                    .name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| key.clone());
                let mut aliases = Vec::new();
                push_alias(&mut aliases, &key);
                push_alias(&mut aliases, &file_id);
                if let Some(startup_class) = entry.startup_wm_class {
                    push_alias(&mut aliases, &startup_class);
                }
                if let Some(executable) = entry.executable {
                    push_alias(&mut aliases, &executable);
                }
                installed
                    .entry(normalize(&key))
                    .or_insert(DiscoveredApplication {
                        key,
                        name,
                        aliases,
                        icon_path: entry
                            .icon
                            .and_then(|name| resolve_icon(&name, data_directories, &icon_themes)),
                        installed: true,
                        running: false,
                        ambiguous: false,
                        ambiguous_aliases: Vec::new(),
                    });
            }
        }

        let mut alias_index = BTreeMap::<String, BTreeSet<String>>::new();
        for app in installed.values() {
            for alias in &app.aliases {
                alias_index
                    .entry(normalize(alias))
                    .or_default()
                    .insert(normalize(&app.key));
            }
        }
        for keys in alias_index.values().filter(|keys| keys.len() > 1) {
            for key in keys {
                if let Some(app) = installed.get_mut(key) {
                    app.ambiguous = true;
                }
            }
        }
        let ambiguous_aliases = alias_index
            .iter()
            .filter(|(_, keys)| keys.len() > 1)
            .map(|(alias, _)| alias.clone())
            .collect::<BTreeSet<_>>();
        for app in installed.values_mut() {
            app.ambiguous_aliases = app
                .aliases
                .iter()
                .filter(|alias| ambiguous_aliases.contains(&normalize(alias)))
                .cloned()
                .collect();
            app.aliases
                .retain(|alias| !ambiguous_aliases.contains(&normalize(alias)));
        }
        Self {
            applications: installed,
            aliases: alias_index,
        }
    }

    pub fn with_windows(&self, windows: &[Window]) -> Vec<DiscoveredApplication> {
        let mut installed = self.applications.clone();
        let mut running_only = BTreeMap::<String, DiscoveredApplication>::new();
        for window in windows {
            let identifiers = window_identifiers(window);
            if identifiers.is_empty() {
                continue;
            }
            let strong = strong_window_identifiers(window);
            let candidates = if strong.is_empty() {
                &identifiers
            } else {
                &strong
            };
            let owners = candidates
                .iter()
                .filter_map(|identifier| self.aliases.get(&normalize(identifier)))
                .filter(|keys| keys.len() == 1)
                .filter_map(BTreeSet::first)
                .collect::<BTreeSet<_>>();
            let matched_key = if owners.len() == 1 {
                owners.first().copied()
            } else {
                None
            };
            if owners.len() > 1 {
                continue;
            }
            if let Some((key, app)) =
                matched_key.and_then(|key| installed.get_mut(key).map(|app| (key, app)))
            {
                app.running = true;
                for identifier in identifiers {
                    if self
                        .aliases
                        .get(&normalize(&identifier))
                        .is_none_or(|keys| keys.len() == 1 && keys.contains(key))
                    {
                        push_alias(&mut app.aliases, &identifier);
                    }
                }
                continue;
            }

            let Some(identity) = preferred_identifier(window) else {
                continue;
            };
            let key = normalize(identity);
            let app = running_only.entry(key.clone()).or_insert_with(|| {
                let mut aliases = Vec::new();
                push_alias(&mut aliases, &key);
                DiscoveredApplication {
                    key: key.clone(),
                    name: identity.to_owned(),
                    aliases,
                    icon_path: None,
                    installed: false,
                    running: true,
                    ambiguous: false,
                    ambiguous_aliases: Vec::new(),
                }
            });
            for identifier in identifiers {
                push_alias(&mut app.aliases, &identifier);
            }
        }

        installed.extend(running_only);
        mark_running_alias_collisions(&mut installed);
        installed.into_values().collect()
    }
}

fn mark_running_alias_collisions(applications: &mut BTreeMap<String, DiscoveredApplication>) {
    let mut alias_index = BTreeMap::<String, BTreeSet<String>>::new();
    for app in applications.values() {
        for alias in app.aliases.iter().chain(&app.ambiguous_aliases) {
            alias_index
                .entry(normalize(alias))
                .or_default()
                .insert(app.key.clone());
        }
    }
    let collisions = alias_index
        .into_iter()
        .filter(|(_, keys)| keys.len() > 1)
        .collect::<BTreeMap<_, _>>();
    for app in applications.values_mut() {
        for alias in &app.aliases {
            if collisions.contains_key(&normalize(alias))
                && !app
                    .ambiguous_aliases
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(alias))
            {
                app.ambiguous_aliases.push(alias.clone());
            }
        }
        app.ambiguous |= !app.ambiguous_aliases.is_empty();
        app.aliases
            .retain(|alias| !collisions.contains_key(&normalize(alias)));
    }
}

fn xdg_data_directories() -> Vec<PathBuf> {
    let xdg_data_home = env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let home = env::var_os("HOME").map(PathBuf::from);
    let home_data =
        resolve_user_directory(xdg_data_home.as_deref(), home.as_deref(), ".local/share");
    let system_data = env::var_os("XDG_DATA_DIRS")
        .filter(|value| !value.is_empty())
        .map(|value| {
            env::split_paths(&value)
                .filter(|path| path.is_absolute())
                .collect()
        })
        .unwrap_or_else(|| {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        });
    let mut directories = Vec::new();
    if let Some(home_data) = home_data {
        directories.push(home_data);
    }
    directories.extend(system_data);
    let mut seen = BTreeSet::new();
    directories.retain(|directory| seen.insert(directory.clone()));
    directories
}

fn collect_desktop_files(directory: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_desktop_files(&path, files);
        } else if (file_type.is_file() || file_type.is_symlink() && path.is_file())
            && path
                .extension()
                .is_some_and(|extension| extension == "desktop")
        {
            files.push(path);
        }
    }
}

fn desktop_file_id(relative: &Path) -> Option<String> {
    let components = relative
        .components()
        .map(|component| component.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()?;
    let file_id = components.join("-");
    file_id.ends_with(".desktop").then_some(file_id)
}

fn read_desktop_entry(path: &Path) -> Option<DesktopEntry> {
    let content = fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut values = BTreeMap::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        values.insert(key.trim().to_owned(), value.trim().to_owned());
    }

    let entry_type = values.get("Type").map(String::as_str);
    if entry_type != Some("Application")
        || values.get("Hidden").is_some_and(|value| value == "true")
        || values.get("NoDisplay").is_some_and(|value| value == "true")
    {
        return None;
    }
    let name = localized_name(&values).map(|name| decode_value(&name));
    let startup_wm_class = values
        .get("StartupWMClass")
        .map(|value| decode_value(value));
    let executable = values
        .get("TryExec")
        .and_then(|value| first_exec_argument(value))
        .or_else(|| {
            values
                .get("Exec")
                .and_then(|value| first_exec_argument(value))
        })
        .and_then(|value| executable_alias(&value));
    Some(DesktopEntry {
        name,
        icon: values.get("Icon").map(|value| decode_value(value)),
        startup_wm_class,
        executable,
    })
}

// Resolve browser-supported app icons during catalog discovery. HTTP clients can
// request a catalog key only. They never supply a filename.
fn resolve_icon(name: &str, roots: &[PathBuf], themes: &[String]) -> Option<PathBuf> {
    let path = Path::new(name);
    let supported = matches!(
        path.extension().and_then(|v| v.to_str()),
        Some("png" | "svg")
    );
    if path.is_absolute() {
        return (supported && path.is_file()).then(|| path.to_owned());
    }
    if path.file_name()?.to_str()? != name {
        return None;
    }
    let names = if supported {
        vec![name.to_owned()]
    } else {
        vec![format!("{name}.png"), format!("{name}.svg")]
    };
    for root in roots {
        for theme in themes {
            for size in [
                "48x48", "scalable", "64x64", "32x32", "128x128", "256x256", "96x96", "24x24",
                "16x16", "512x512",
            ] {
                let directory = root.join("icons").join(theme).join(size).join("apps");
                if let Some(path) = names
                    .iter()
                    .map(|name| directory.join(name))
                    .find(|path| path.is_file())
                {
                    return Some(path);
                }
            }
        }
        if let Some(path) = names
            .iter()
            .map(|name| root.join("pixmaps").join(name))
            .find(|path| path.is_file())
        {
            return Some(path);
        }
    }
    None
}

fn icon_theme_order(roots: &[PathBuf], current_theme: Option<&str>) -> Vec<String> {
    let mut themes = current_theme
        .filter(|theme| !theme.is_empty())
        .map(str::to_owned)
        .into_iter()
        .chain(std::iter::once("hicolor".to_owned()))
        .collect::<BTreeSet<_>>();
    for root in roots {
        if let Ok(entries) = fs::read_dir(root.join("icons")) {
            themes.extend(entries.flatten().filter_map(|entry| {
                entry.file_type().ok().filter(|kind| kind.is_dir())?;
                entry.file_name().into_string().ok()
            }));
        }
    }
    let mut themes = themes.into_iter().collect::<Vec<_>>();
    if let Some(current_theme) = current_theme {
        themes.sort_by_key(|theme| {
            if theme == current_theme {
                0
            } else if theme == "hicolor" {
                1
            } else {
                2
            }
        });
    } else {
        themes.sort_by_key(|theme| if theme == "hicolor" { 0 } else { 1 });
    }
    themes
}

fn current_icon_theme() -> Option<String> {
    if let Some(theme) = env::var("GTK_ICON_THEME")
        .ok()
        .filter(|theme| !theme.trim().is_empty())
    {
        return Some(theme.trim().to_owned());
    }
    let xdg_config_home = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let config = resolve_user_directory(xdg_config_home.as_deref(), home.as_deref(), ".config");
    if let Some(config) = config {
        for version in ["gtk-4.0", "gtk-3.0"] {
            if let Some(theme) = read_icon_theme(&config.join(version).join("settings.ini")) {
                return Some(theme);
            }
        }
    }
    if let Some(home) = home
        && let Some(theme) = read_icon_theme(&home.join(".gtkrc-2.0"))
    {
        return Some(theme);
    }
    None
}

fn resolve_user_directory(
    xdg_home: Option<&Path>,
    home: Option<&Path>,
    fallback_suffix: &str,
) -> Option<PathBuf> {
    xdg_home
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| {
            home.filter(|path| path.is_absolute())
                .map(|path| path.join(fallback_suffix))
        })
}

fn read_icon_theme(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()?.lines().find_map(|line| {
        let (key, value) = line.trim().split_once('=')?;
        (key.trim() == "gtk-icon-theme-name")
            .then(|| value.trim().trim_matches('"').trim().to_owned())
            .filter(|theme| !theme.is_empty())
    })
}

fn localized_name(values: &BTreeMap<String, String>) -> Option<String> {
    for locale in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        let Some(locale) = env::var(locale).ok().filter(|locale| !locale.is_empty()) else {
            continue;
        };
        for candidate in locale_candidates(&locale) {
            if let Some(name) = values.get(&format!("Name[{candidate}]")) {
                return Some(name.clone());
            }
        }
    }
    values.get("Name").cloned()
}

fn locale_candidates(locale: &str) -> Vec<String> {
    let locale = locale.split(':').next().unwrap_or(locale);
    let without_encoding = locale.split('.').next().unwrap_or(locale);
    let mut candidates = Vec::new();
    if !without_encoding.is_empty() {
        candidates.push(without_encoding.to_owned());
    }
    let without_modifier = without_encoding
        .split('@')
        .next()
        .unwrap_or(without_encoding);
    if !without_modifier.is_empty() && !candidates.iter().any(|value| value == without_modifier) {
        candidates.push(without_modifier.to_owned());
    }
    let language = without_modifier
        .split('_')
        .next()
        .unwrap_or(without_modifier);
    if !language.is_empty() && !candidates.iter().any(|value| value == language) {
        candidates.push(language.to_owned());
    }
    candidates
}

fn decode_value(value: &str) -> String {
    let mut decoded = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        if character == '\\' {
            match chars.next() {
                Some('s') => decoded.push(' '),
                Some('n') => decoded.push('\n'),
                Some('t') => decoded.push('\t'),
                Some('r') => decoded.push('\r'),
                Some('\\') => decoded.push('\\'),
                Some(other) => {
                    decoded.push('\\');
                    decoded.push(other);
                }
                None => decoded.push('\\'),
            }
        } else {
            decoded.push(character);
        }
    }
    decoded
}

fn first_exec_argument(command: &str) -> Option<String> {
    let mut argument = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut started = false;
    for character in command.chars() {
        if escaped {
            argument.push(character);
            escaped = false;
            continue;
        }
        match character {
            '\\' if in_quotes => escaped = true,
            '"' => {
                in_quotes = !in_quotes;
                started = true;
            }
            character if character.is_whitespace() && !in_quotes => {
                if started {
                    break;
                }
            }
            _ => {
                argument.push(character);
                started = true;
            }
        }
    }
    (!argument.is_empty()).then_some(argument)
}

fn executable_alias(executable: &str) -> Option<String> {
    let basename = Path::new(executable).file_name()?.to_str()?;
    let normalized = normalize(basename);
    let generic_launchers = [
        "env",
        "flatpak",
        "snap",
        "sh",
        "bash",
        "dash",
        "zsh",
        "fish",
        "python",
        "python2",
        "python3",
        "ruby",
        "java",
        "gtk-launch",
        "xdg-open",
        "gio",
        "kioclient",
        "kde-open",
        "kde-open5",
    ];
    (!generic_launchers.contains(&normalized.as_str())).then(|| basename.to_owned())
}

fn window_identifiers(window: &Window) -> Vec<String> {
    let mut identifiers = strong_window_identifiers(window);
    if let Some(value) = window.instance.as_deref() {
        push_alias(&mut identifiers, value);
    }
    identifiers
}

fn strong_window_identifiers(window: &Window) -> Vec<String> {
    let mut identifiers = Vec::new();
    for value in [&window.desktop_app_id, &window.app_id, &window.class]
        .into_iter()
        .flatten()
    {
        push_alias(&mut identifiers, value);
        if let Some(without_extension) = value.strip_suffix(".desktop") {
            push_alias(&mut identifiers, without_extension);
        }
    }
    identifiers
}

fn preferred_identifier(window: &Window) -> Option<&str> {
    window
        .desktop_app_id
        .as_deref()
        .or(window.app_id.as_deref())
        .or(window.class.as_deref())
        .or(window.instance.as_deref())
        .filter(|value| !value.trim().is_empty())
}

fn push_alias(aliases: &mut Vec<String>, value: &str) {
    let value = value.trim();
    if !value.is_empty()
        && !aliases
            .iter()
            .any(|alias| normalize(alias) == normalize(value))
    {
        aliases.push(value.to_owned());
    }
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{icon_theme_order, resolve_icon, resolve_user_directory};

    #[test]
    fn relative_user_directories_are_ignored() {
        assert_eq!(
            resolve_user_directory(
                Some(Path::new("relative-xdg")),
                Some(Path::new("relative-home")),
                ".local/share"
            ),
            None
        );
        assert_eq!(
            resolve_user_directory(
                Some(Path::new("relative-xdg")),
                Some(Path::new("/home/user")),
                ".local/share"
            ),
            Some(PathBuf::from("/home/user/.local/share"))
        );
        assert_eq!(
            resolve_user_directory(Some(Path::new("/state/data")), None, ".local/share"),
            Some(PathBuf::from("/state/data"))
        );
    }

    #[test]
    fn icon_lookup_prefers_the_selected_theme_then_uses_hicolor() {
        let root = tempfile::tempdir().unwrap();
        let selected = root.path().join("icons/Qogir/scalable/apps/sample.svg");
        let fallback = root.path().join("icons/hicolor/48x48/apps/sample.png");
        std::fs::create_dir_all(selected.parent().unwrap()).unwrap();
        std::fs::create_dir_all(fallback.parent().unwrap()).unwrap();
        std::fs::write(&selected, "<svg/>").unwrap();
        std::fs::write(&fallback, b"png").unwrap();

        assert_eq!(
            resolve_icon(
                "sample",
                &[root.path().to_owned()],
                &icon_theme_order(&[root.path().to_owned()], Some("Qogir"))
            ),
            Some(selected)
        );
        assert_eq!(
            resolve_icon(
                "sample",
                &[root.path().to_owned()],
                &icon_theme_order(&[root.path().to_owned()], None)
            ),
            Some(fallback)
        );
    }
}
