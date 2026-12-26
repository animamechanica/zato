//! Observe real connector calls without creating a pool per request.
//! Includes TCP (or Unix socket) and TLS where enabled. Pool checkout may
//! race a fresh dial, so this measures work, not the identity of the winner.
use std::{
    cell::Cell,
    pin::Pin,
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tower::Service;
tokio::task_local! {static DIAL: Cell<Option<Duration>>;}

#[derive(Clone)]
pub(super) struct Measured<S>(pub(super) S);
impl<S, R> Service<R> for Measured<S>
where
    S: Service<R>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(cx)
    }
    fn call(&mut self, req: R) -> Self::Future {
        let start = Instant::now();
        let fut = self.0.call(req);
        Box::pin(async move {
            let result = fut.await;
            let _ = DIAL.try_with(|timer| {
                timer.set(Some(timer.get().unwrap_or_default() + start.elapsed()))
            });
            result
        })
    }
}

pub(crate) async fn send(
    req: reqwest::RequestBuilder,
) -> (Result<reqwest::Response, reqwest::Error>, Option<Duration>) {
    DIAL.scope(Cell::new(None), async move {
        (req.send().await, DIAL.with(Cell::get))
    })
    .await
}
