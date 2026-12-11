use std::fs;

use aw_limiter::desktop::{
    app_catalog::discover_applications_from,
    model::{Window, WindowId},
};

fn write_desktop(dir: &std::path::Path, relative_path: &str, contents: &str) {
    let path = dir.join("applications").join(relative_path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn window(id: &str, app_id: Option<&str>, class: Option<&str>, title: &str) -> Window {
    Window {
        id: WindowId::new(id),
        app_id: app_id.map(str::to_owned),
        class: class.map(str::to_owned),
        instance: None,
        desktop_app_id: None,
        title: Some(title.into()),
        pid: None,
        workspace: None,
        focused: false,
        minimized: None,
        floating: None,
        scratchpad: false,
        managed_hidden: false,
        backend_tag: None,
    }
}

fn launcher(name: &str, startup_class: &str, extra: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec=sample-app %U\nStartupWMClass={startup_class}\n{extra}"
    )
}

#[test]
fn associates_a_desktop_icon_with_its_app_without_exposing_its_path() {
    let data = tempfile::tempdir().unwrap();
    let directory = data.path().join("icons/hicolor/48x48/apps");
    fs::create_dir_all(&directory).unwrap();
    let icon = directory.join("sample.png");
    fs::write(&icon, b"example").unwrap();
    write_desktop(
        data.path(),
        "sample.desktop",
        &launcher("Sample", "Sample", "Icon=sample\n"),
    );
    let apps = discover_applications_from(&[data.path().to_owned()], &[]);
    assert_eq!(apps[0].icon_path.as_ref(), Some(&icon));
    assert!(
        !serde_json::to_string(&apps)
            .unwrap()
            .contains(&*icon.to_string_lossy())
    );
}

#[test]
fn discovers_nested_ids_and_prefers_user_entries_over_system_entries() {
    let user = tempfile::tempdir().unwrap();
    let system = tempfile::tempdir().unwrap();
    write_desktop(
        user.path(),
        "vendor/sample.desktop",
        &launcher("User Sample", "UserSample", ""),
    );
    write_desktop(
        system.path(),
        "vendor/sample.desktop",
        &launcher("System Sample", "SystemSample", ""),
    );

    let apps = discover_applications_from(&[user.path().to_owned(), system.path().to_owned()], &[]);

    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].key, "vendor-sample");
    assert_eq!(apps[0].name, "User Sample");
    assert!(
        apps[0]
            .aliases
            .iter()
            .any(|alias| alias == "vendor-sample.desktop")
    );
    assert!(apps[0].aliases.iter().any(|alias| alias == "UserSample"));
    assert!(apps[0].installed);
    assert!(!apps[0].running);
}

#[test]
fn excludes_hidden_and_non_application_desktop_entries() {
    let data = tempfile::tempdir().unwrap();
    write_desktop(
        data.path(),
        "hidden.desktop",
        &launcher("Hidden", "hidden", "Hidden=true\n"),
    );
    write_desktop(
        data.path(),
        "service.desktop",
        "[Desktop Entry]\nType=Link\nName=Service\nURL=https://example.com\n",
    );

    let apps = discover_applications_from(&[data.path().to_owned()], &[]);
    assert!(apps.is_empty());
}

#[test]
fn hidden_user_entry_masks_the_lower_priority_system_launcher() {
    let user = tempfile::tempdir().unwrap();
    let system = tempfile::tempdir().unwrap();
    write_desktop(
        user.path(),
        "vendor/sample.desktop",
        "[Desktop Entry]\nType=Application\nName=Sample\nHidden=true\n",
    );
    write_desktop(
        system.path(),
        "vendor/sample.desktop",
        &launcher("Sample", "SampleClass", ""),
    );

    let apps = discover_applications_from(&[user.path().to_owned(), system.path().to_owned()], &[]);

    assert!(apps.is_empty());
}

#[test]
fn merges_running_identifiers_and_never_uses_window_titles() {
    let data = tempfile::tempdir().unwrap();
    write_desktop(
        data.path(),
        "org.example.Sample.desktop",
        &launcher("Sample", "SampleClass", ""),
    );
    let windows = [window(
        "1",
        Some("org.example.Sample"),
        Some("ObservedClass"),
        "A sensitive window title",
    )];

    let apps = discover_applications_from(&[data.path().to_owned()], &windows);
    let sample = apps
        .iter()
        .find(|app| app.key == "org.example.Sample")
        .unwrap();
    assert!(sample.running);
    assert!(sample.aliases.iter().any(|alias| alias == "ObservedClass"));
    assert!(
        !sample
            .aliases
            .iter()
            .any(|alias| alias == "A sensitive window title")
    );
}

#[test]
fn reports_running_only_windows_by_identity_and_marks_alias_collisions() {
    let data = tempfile::tempdir().unwrap();
    write_desktop(
        data.path(),
        "one.desktop",
        &launcher("One", "SharedClass", ""),
    );
    write_desktop(
        data.path(),
        "two.desktop",
        &launcher("Two", "SharedClass", ""),
    );
    let windows = [window(
        "1",
        Some("org.example.LiveOnly"),
        Some("LiveClass"),
        "Must not be used",
    )];

    let apps = discover_applications_from(&[data.path().to_owned()], &windows);
    let one = apps.iter().find(|app| app.key == "one").unwrap();
    let two = apps.iter().find(|app| app.key == "two").unwrap();
    let live = apps
        .iter()
        .find(|app| app.key == "org.example.liveonly")
        .unwrap();
    assert!(one.ambiguous && two.ambiguous);
    assert!(!one.aliases.iter().any(|alias| alias == "SharedClass"));
    assert!(!two.aliases.iter().any(|alias| alias == "SharedClass"));
    assert!(live.running);
    assert!(!live.installed);
    assert_ne!(live.name, "Must not be used");
}

#[test]
fn prefers_specific_app_id_when_a_weaker_class_alias_is_ambiguous() {
    let data = tempfile::tempdir().unwrap();
    write_desktop(
        data.path(),
        "org.example.One.desktop",
        &launcher("One", "SharedClass", ""),
    );
    write_desktop(
        data.path(),
        "org.example.Two.desktop",
        &launcher("Two", "SharedClass", ""),
    );
    let windows = [window(
        "1",
        Some("org.example.One"),
        Some("SharedClass"),
        "Window title",
    )];

    let apps = discover_applications_from(&[data.path().to_owned()], &windows);
    let one = apps
        .iter()
        .find(|app| app.key == "org.example.One")
        .unwrap();
    let two = apps
        .iter()
        .find(|app| app.key == "org.example.Two")
        .unwrap();

    assert!(one.running);
    assert!(!two.running);
    assert!(one.ambiguous);
    assert!(two.ambiguous);
}

#[test]
fn does_not_use_generic_launcher_commands_as_app_aliases() {
    let data = tempfile::tempdir().unwrap();
    write_desktop(
        data.path(),
        "org.example.One.desktop",
        "[Desktop Entry]\nType=Application\nName=One\nExec=flatpak run org.example.One\n",
    );
    write_desktop(
        data.path(),
        "org.example.Two.desktop",
        "[Desktop Entry]\nType=Application\nName=Two\nExec=flatpak run org.example.Two\n",
    );

    let apps = discover_applications_from(&[data.path().to_owned()], &[]);

    assert!(
        apps.iter()
            .all(|app| !app.aliases.iter().any(|alias| alias == "flatpak"))
    );
}

#[test]
fn a_generic_instance_never_merges_an_unrelated_window_into_an_installed_app() {
    let data = tempfile::tempdir().unwrap();
    write_desktop(
        data.path(),
        "sample.desktop",
        &launcher("Sample", "SampleClass", ""),
    );
    let mut other = window("other", None, Some("OtherClass"), "Other");
    other.instance = Some("sample-app".into());
    let apps = discover_applications_from(&[data.path().to_owned()], &[other]);
    let sample = apps.iter().find(|app| app.key == "sample").unwrap();
    let other = apps.iter().find(|app| app.key == "otherclass").unwrap();
    assert!(!sample.running);
    assert!(other.running);
    for app in [sample, other] {
        assert!(
            app.ambiguous_aliases
                .iter()
                .any(|alias| alias == "sample-app")
        );
    }
}
