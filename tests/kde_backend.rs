use aw_limiter::desktop::backends::kde::{DBUS_INTERFACE, DBUS_NAME, DBUS_PATH, PROTOCOL_VERSION};

#[test]
fn kwin_bridge_uses_a_versioned_session_dbus_contract() {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(DBUS_NAME, "org.awlimiter.Desktop");
    assert_eq!(DBUS_PATH, "/org/awlimiter/Desktop");
    assert_eq!(DBUS_INTERFACE, "org.awlimiter.Desktop1");
}
