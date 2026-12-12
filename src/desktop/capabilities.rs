use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub list_windows: bool,
    pub focused_window: bool,
    pub window_events: bool,
    pub hide: bool,
    pub minimize: bool,
    pub restore: bool,
    pub close: bool,
}

impl Capabilities {
    /// Continuous restrictions can hide or minimize windows. Close requests
    /// are reported separately because they cannot be reversed or restored.
    pub fn can_continuously_restrict(self) -> bool {
        self.hide || self.minimize
    }

    /// Full protection needs a window snapshot, an event stream, a reversible
    /// operation, and restoration support.
    pub fn supports_continuous_enforcement(self) -> bool {
        self.list_windows && self.window_events && self.restore && self.can_continuously_restrict()
    }
}

#[cfg(test)]
mod tests {
    use super::Capabilities;

    #[test]
    fn close_alone_does_not_count_as_continuous_restriction() {
        let capabilities = Capabilities {
            list_windows: true,
            window_events: true,
            restore: true,
            close: true,
            ..Capabilities::default()
        };

        assert!(!capabilities.can_continuously_restrict());
        assert!(!capabilities.supports_continuous_enforcement());
    }

    #[test]
    fn hiding_or_minimizing_counts_as_continuous_restriction() {
        for capabilities in [
            Capabilities {
                hide: true,
                ..Capabilities::default()
            },
            Capabilities {
                minimize: true,
                ..Capabilities::default()
            },
        ] {
            assert!(capabilities.can_continuously_restrict());
        }
    }

    #[test]
    fn continuous_enforcement_requires_every_supporting_capability() {
        let capabilities = Capabilities {
            list_windows: true,
            window_events: true,
            restore: true,
            hide: true,
            ..Capabilities::default()
        };
        assert!(capabilities.supports_continuous_enforcement());

        assert!(
            !Capabilities {
                restore: false,
                ..capabilities
            }
            .supports_continuous_enforcement()
        );
    }
}
