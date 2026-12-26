#[derive(Clone, Default)]
pub struct VideoMode {
    #[cfg(feature = "receiver-probe")]
    pub receiver: Option<std::sync::Arc<crate::receiver_session::ReceiverSession>>,
}

impl VideoMode {
    pub fn source(&self) -> &'static str {
        #[cfg(feature = "receiver-probe")]
        if self.receiver.is_some() {
            return "receiver-fixture";
        }
        "synthetic"
    }

    pub fn set_visible(&self, visible: bool) {
        #[cfg(feature = "receiver-probe")]
        if let Some(receiver) = &self.receiver {
            receiver.set_visible(visible);
        }
        let _ = visible;
    }

    pub fn cancel(&self) {
        #[cfg(feature = "receiver-probe")]
        if let Some(receiver) = &self.receiver {
            receiver.cancel();
        }
    }

    pub async fn shutdown(&self) -> Result<(), &'static str> {
        #[cfg(feature = "receiver-probe")]
        if let Some(receiver) = &self.receiver {
            return receiver.shutdown().await;
        }
        Ok(())
    }
}
