//! The adapter groups register here as they land. The stub accepts requests
//! without network traffic and is available for tests of the common interface.
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
pub struct Stub;

#[async_trait]
impl Engine for Stub {
    fn id(&self) -> &'static str {
        "stub"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::General]
    }
    fn needs_key(&self) -> bool {
        false
    }
    async fn search(&self, _q: &Query, _ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        Ok(Vec::new())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stub_registers_through_the_shared_interface() {
        let adapter: Box<dyn Engine> = Box::new(Stub);
        assert_eq!(adapter.id(), "stub");
        assert_eq!(adapter.categories(), &[Category::General]);
        assert!(!adapter.needs_key());
    }
}

#[cfg(engine_code)]
pub mod code;
#[cfg(engine_general)]
pub mod general;
#[cfg(engine_media)]
pub mod media;
#[cfg(engine_science)]
pub mod science;

/// Only adapters supplied by the production build are registered.
pub fn engines() -> Vec<Box<dyn Engine>> {
    #[allow(unused_mut)]
    let mut list = Vec::new();
    #[cfg(engine_general)]
    list.extend(general::engines());
    #[cfg(engine_code)]
    list.extend(code::engines());
    #[cfg(engine_science)]
    list.extend(science::engines());
    #[cfg(engine_media)]
    list.extend(media::engines());
    list
}
