pub mod homarr;

use crate::app::Engine;
use axum::Router;
use std::sync::Arc;

pub trait Integration: Send + Sync {
    fn id(&self) -> &'static str;
    fn routes(&self, engine: Arc<Engine>) -> Router;
}

pub fn mount_integrations(engine: Arc<Engine>) -> Router {
    let list: Vec<Box<dyn Integration>> = vec![Box::new(homarr::HomarrV2)];
    let mut router = Router::new();
    for item in list {
        router = router.nest(&format!("/{}", item.id()), item.routes(engine.clone()));
    }
    router
}
