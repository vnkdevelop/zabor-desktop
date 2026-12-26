use super::account::files::Binding;
use super::chat_io::ChatIo;
use super::file_control::Entry;
use crate::chat::{ChatError, DownloadTicket, FileBegin, FileBegun};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(super) type Pending = Pin<Box<dyn Future<Output = Completed> + Send>>;

pub(super) struct Completed {
    pub(super) binding: Binding,
    pub(super) original: DownloadTicket,
    pub(super) control: Option<Arc<Entry>>,
    pub(super) consumption: Option<crate::files::flow::Consumed>,
    pub(super) result: Result<FileBegun, ChatError>,
}

pub(super) fn start(
    io: &ChatIo,
    binding: Binding,
    control: Option<Arc<Entry>>,
    begin: FileBegin,
    stop: CancellationToken,
    consumption: Option<crate::files::flow::Consumed>,
) -> Pending {
    let original = begin.original().clone();
    let query = io.begin_incoming(begin, binding.clone(), stop);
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
