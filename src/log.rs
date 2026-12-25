//! One JSON line per event on standard error, each with the run it belongs to.

use std::thread::{Scope, ScopedJoinHandle};

use tracing::{Span, Subscriber};
use tracing_subscriber::fmt::MakeWriter;

pub fn json(writer: impl for<'a> MakeWriter<'a> + Send + Sync + 'static) -> impl Subscriber + Send + Sync {
    tracing_subscriber::fmt()
        .json()
        .flatten_event(true)
        .with_current_span(false)
        .with_writer(writer)
        .finish()
}

/// A thread whose lines belong to the same run. A plain one knows of none.
pub fn spawn<'scope, T: Send + 'scope>(
    scope: &'scope Scope<'scope, '_>,
    work: impl FnOnce() -> T + Send + 'scope,
) -> ScopedJoinHandle<'scope, T> {
    let run = Span::current();
    scope.spawn(move || run.in_scope(work))
}
