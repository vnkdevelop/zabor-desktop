use super::account::{Error, Reply};
use crate::chat_transport::ControlObservation;
use crate::critical_intents::IntentTicket;
use std::future::Future;
use std::pin::Pin;
use tokio_util::sync::CancellationToken;

pub(super) const MAX_QUERIES: u8 = 4;

pub(super) struct Pending {
    pub(super) ticket: IntentTicket,
    pub(super) owner: String,
    pub(super) peer: String,
    pub(super) stop: CancellationToken,
    pub(super) reply: Option<Reply>,
    pub(super) queries: u8,
    query: Pin<Box<dyn Future<Output = Result<ControlObservation, Error>> + Send>>,
    #[cfg(debug_assertions)]
    pub(super) span: Option<crate::file_trace::Span>,
}

pub(super) struct Completed {
    pub(super) ticket: IntentTicket,
    pub(super) owner: String,
    pub(super) peer: String,
    pub(super) reply: Option<Reply>,
    pub(super) observed: Result<ControlObservation, Error>,
    pub(super) queries: u8,
    #[cfg(debug_assertions)]
    pub(super) span: Option<crate::file_trace::Span>,
}

impl Pending {
    pub(super) fn new(
        ticket: IntentTicket,
        owner: String,
        peer: String,
        stop: CancellationToken,
        reply: Option<Reply>,
        query: impl Future<Output = Result<ControlObservation, Error>> + Send + 'static,
    ) -> Self {
        Self {
            ticket,
            owner,
            peer,
            stop,
            reply,
            queries: 1,
            query: Box::pin(query),
            #[cfg(debug_assertions)]
            span: None,
        }
    }

    pub(super) async fn next(&mut self) -> Result<ControlObservation, Error> {
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => Err(Error::Cancelled),
            result = self.query.as_mut() => result,
        }
    }

    pub(super) fn complete(self, observed: Result<ControlObservation, Error>) -> Completed {
        Completed {
            ticket: self.ticket,
            owner: self.owner,
            peer: self.peer,
            reply: self.reply,
            observed,
            queries: self.queries,
            #[cfg(debug_assertions)]
            span: self.span,
        }
    }
}
