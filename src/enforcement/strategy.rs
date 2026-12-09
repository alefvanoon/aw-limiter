use crate::{
    desktop::{backend::RestrictionStrategy, capabilities::Capabilities},
    error::{Error, Result},
};

pub fn resolve_strategy(
    requested: RestrictionStrategy,
    capabilities: Capabilities,
) -> Result<RestrictionStrategy> {
    match requested {
        RestrictionStrategy::Auto if capabilities.hide => Ok(RestrictionStrategy::Hide),
        RestrictionStrategy::Auto if capabilities.minimize => Ok(RestrictionStrategy::Minimize),
        RestrictionStrategy::Auto => Err(Error::UnsupportedOperation(
            "backend cannot hide or minimize windows".into(),
        )),
        RestrictionStrategy::Hide if capabilities.hide => Ok(RestrictionStrategy::Hide),
        RestrictionStrategy::Hide => Err(Error::UnsupportedOperation(
            "backend does not support hiding windows".into(),
        )),
        RestrictionStrategy::Minimize if capabilities.minimize => Ok(RestrictionStrategy::Minimize),
        RestrictionStrategy::Minimize => Err(Error::UnsupportedOperation(
            "backend does not support minimizing windows".into(),
        )),
    }
}
