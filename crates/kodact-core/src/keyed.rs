//! A provider around another that knows where its key came from.
//!
//! - A key from a helper command (`apiKeyHelper`) may be a token that lasts an hour (`gcloud auth
//!   print-access-token`, an SSO login). When the endpoint refuses it (401), the command runs again
//!   and the request goes once more with what it prints, so a long session outlives its token.
//! - An error from a named endpoint (`endpoints`) names that endpoint's own settings and variable,
//!   not the ones a session with a single endpoint uses.

use std::sync::{Arc, RwLock};

use kodact_api::auth::Origin;
use kodact_api::{ApiError, EventStream, Provider};
use kodact_types::MessagesRequest;
use tokio_util::sync::CancellationToken;

/// Runs the helper and makes the provider with the key it printed.
pub(crate) type Remake = Arc<dyn Fn() -> Result<Arc<dyn Provider>, String> + Send + Sync>;

pub(crate) struct Keyed {
    inner: RwLock<Arc<dyn Provider>>,
    remake: Option<Remake>,
    origin: Option<Origin>,
    /// One run of the helper at a time: agents refused together share the new key.
    renewing: tokio::sync::Mutex<()>,
}

impl Keyed {
    pub(crate) fn new(inner: Arc<dyn Provider>, remake: Option<Remake>, origin: Option<Origin>) -> Self {
        Keyed { inner: RwLock::new(inner), remake, origin, renewing: tokio::sync::Mutex::new(()) }
    }

    fn now(&self) -> Arc<dyn Provider> {
        self.inner.read().unwrap().clone()
    }

    fn named(&self, e: ApiError) -> ApiError {
        match self.origin {
            Some(o) => e.with_origin(o),
            None => e,
        }
    }

    /// The provider to try again with after `refused` was given a 401: another request's new one,
    /// or one made now. `None` when there is no helper, or it can't give a key.
    async fn renewed(&self, refused: &Arc<dyn Provider>, e: &ApiError) -> Option<Arc<dyn Provider>> {
        let remake = self.remake.clone()?;
        if !matches!(e, ApiError::Http { status: 401, .. }) {
            return None;
        }
        let _one = self.renewing.lock().await;
        let now = self.now();
        if !Arc::ptr_eq(&now, refused) {
            return Some(now);
        }
        match tokio::task::spawn_blocking(move || remake()).await.ok()? {
            Ok(p) => {
                *self.inner.write().unwrap() = p.clone();
                Some(p)
            }
            Err(why) => {
                tracing::warn!(%why, "the key helper gave no new key");
                None
            }
        }
    }
}

#[async_trait::async_trait]
impl Provider for Keyed {
    fn name(&self) -> &str {
        // The kind of endpoint doesn't change with its key.
        match self.now().name() {
            "openai" => "openai",
            "gemini" => "gemini",
            _ => "messages",
        }
    }

    async fn stream(&self, request: MessagesRequest, cancel: CancellationToken) -> Result<EventStream, ApiError> {
        let p = self.now();
        if self.remake.is_none() {
            return p.stream(request, cancel).await.map_err(|e| self.named(e));
        }
        let e = match p.stream(request.clone(), cancel.clone()).await {
            Ok(s) => return Ok(s),
            Err(e) => e,
        };
        let next = tokio::select! {
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
            next = self.renewed(&p, &e) => next,
        };
        match next {
            Some(p) => p.stream(request, cancel).await.map_err(|e| self.named(e)),
            None => Err(self.named(e)),
        }
    }

    async fn count_tokens(&self, request: &MessagesRequest) -> Option<u64> {
        self.now().count_tokens(request).await
    }

    fn resends_reasoning(&self, model: &str) -> bool {
        self.now().resends_reasoning(model)
    }

    fn origin(&self) -> Option<Origin> {
        self.origin.or_else(|| self.now().origin())
    }

    fn base_url(&self) -> Option<String> {
        self.now().base_url()
    }

    async fn list_models(&self) -> Option<Result<Vec<String>, ApiError>> {
        let p = self.now();
        let r = match p.list_models().await? {
            Ok(ids) => Ok(ids),
            Err(e) => match self.renewed(&p, &e).await {
                Some(p) => p.list_models().await?,
                None => Err(e),
            },
        };
        Some(r.map_err(|e| self.named(e)))
    }
}
