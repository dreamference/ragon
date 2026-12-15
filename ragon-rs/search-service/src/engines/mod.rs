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
