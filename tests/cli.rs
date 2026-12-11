use aw_limiter::{cli::Cli, desktop::detection::BackendKind};
use clap::Parser;

#[test]
fn parses_focus_on_off_and_status_commands() {
    for args in [
        vec!["aw-limiter", "focus", "on"],
        vec!["aw-limiter", "focus", "off"],
        vec!["aw-limiter", "focus", "status"],
        vec!["aw-limiter", "focus", "status", "--json"],
    ] {
        let display = args.join(" ");
        assert!(
            Cli::try_parse_from(args).is_ok(),
            "expected command to parse: {display}"
        );
    }
}

#[test]
fn parses_dashboard_command_and_json_output() {
    for args in [
        vec!["aw-limiter", "dashboard"],
        vec!["aw-limiter", "dashboard", "--json"],
    ] {
        assert!(Cli::try_parse_from(args).is_ok());
    }
}

#[test]
fn parses_brave_native_host_install_command() {
    assert!(
        Cli::try_parse_from([
            "aw-limiter",
            "browser",
            "install",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        ])
        .is_ok()
    );
}

#[test]
fn daemon_accepts_only_supported_backend_overrides() {
    assert!(Cli::try_parse_from(["aw-limiter", "daemon"]).is_ok());
    for backend in BackendKind::ALL {
        let name = backend.as_str();
        assert!(
            Cli::try_parse_from(["aw-limiter", "daemon", "--backend", name]).is_ok(),
            "expected daemon backend to parse: {name}"
        );
        assert!(
            Cli::try_parse_from(["aw-limiter", "desktop", "detect", "--backend", name]).is_ok(),
            "expected detection backend to parse: {name}"
        );
    }
    assert!(Cli::try_parse_from(["aw-limiter", "daemon", "--backend", "plasma"]).is_err());
}
