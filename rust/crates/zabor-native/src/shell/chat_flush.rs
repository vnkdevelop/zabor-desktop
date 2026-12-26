use super::account::files::Binding;
use super::chat_io::ChatIo;
use super::file_control::Entry;
use crate::chat::{ChatError, DownloadTicket, FileFlush, FileFlushed};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(super) const MAX_PENDING: usize = 8;

pub(super) type Pending = Pin<Box<dyn Future<Output = Completed> + Send>>;

pub(super) struct Completed {
    pub(super) binding: Binding,
    pub(super) original: DownloadTicket,
    pub(super) control: Option<Arc<Entry>>,
    pub(super) consumption: Option<crate::files::flow::Consumed>,
    pub(super) result: Result<FileFlushed, ChatError>,
}

pub(super) fn start(
    io: &ChatIo,
    binding: Binding,
    control: Option<Arc<Entry>>,
    flush: FileFlush,
    stop: CancellationToken,
    consumption: Option<crate::files::flow::Consumed>,
) -> Pending {
    let original = flush.original().clone();
    let query = io.flush_incoming(flush, binding.clone(), stop);
    Box::pin(async move {
        let result = query.await;
        Completed {
            binding,
            original,
            control,
            consumption,
            result,
        }
    })
}
