use crate::critical_intents::{CriticalAction, CriticalIntents, IntentScope, IntentTicket};
use std::sync::Arc;
use tokio::sync::mpsc;

pub trait ScopedCommand {
    fn scope(&self) -> IntentScope;
    fn critical_action(&self) -> Option<CriticalAction>;
}

pub struct QueuedCommand<C> {
    pub command: C,
    pub ticket: IntentTicket,
}

pub struct CommandQueue<C> {
    pub sender: mpsc::Sender<QueuedCommand<C>>,
    pub intents: Arc<CriticalIntents>,
}

impl<C> Clone for CommandQueue<C> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            intents: self.intents.clone(),
        }
    }
}

impl<C: ScopedCommand> CommandQueue<C> {
    pub fn try_send(
        &self,
        command: C,
    ) -> Result<(), Box<mpsc::error::TrySendError<QueuedCommand<C>>>> {
        let queued = QueuedCommand {
            command,
            ticket: self.intents.ticket(),
        };
        if self.sender.is_closed() {
            return Err(Box::new(mpsc::error::TrySendError::Closed(queued)));
        }
        match queued.command.critical_action() {
            Some(action) => self.intents.request(action),
            None => return self.sender.try_send(queued).map_err(Box::new),
        }
        Ok(())
    }

    pub async fn send(
        &self,
        command: C,
    ) -> Result<(), Box<mpsc::error::SendError<QueuedCommand<C>>>> {
        let queued = QueuedCommand {
            command,
            ticket: self.intents.ticket(),
        };
        if self.sender.is_closed() {
            return Err(Box::new(mpsc::error::SendError(queued)));
        }
        match queued.command.critical_action() {
            Some(action) => self.intents.request(action),
            None => return self.sender.send(queued).await.map_err(Box::new),
        }
        Ok(())
    }
}

impl<C: ScopedCommand> QueuedCommand<C> {
    pub fn is_current(&self, intents: &CriticalIntents) -> bool {
        intents.is_current(self.ticket, self.command.scope())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    enum Command {
        Session,
        Voice,
        Leave,
        Logout,
    }

    impl ScopedCommand for Command {
        fn scope(&self) -> IntentScope {
            match self {
                Self::Voice | Self::Leave => IntentScope::Voice,
                _ => IntentScope::Session,
            }
        }
        fn critical_action(&self) -> Option<CriticalAction> {
            match self {
                Self::Leave => Some(CriticalAction::Leave),
                Self::Logout => Some(CriticalAction::Logout),
                _ => None,
            }
        }
    }

    fn queue() -> (
        CommandQueue<Command>,
        mpsc::Receiver<QueuedCommand<Command>>,
    ) {
        let (sender, receiver) = mpsc::channel(1);
        (
            CommandQueue {
                sender,
                intents: Arc::new(CriticalIntents::default()),
            },
            receiver,
        )
    }

    #[tokio::test]
    async fn critical_intents_bypass_a_full_queue_and_keep_original_scope_retirement() {
        let (queue, mut receiver) = queue();
        assert!(queue.try_send(Command::Voice).is_ok());
        assert!(queue.try_send(Command::Session).is_err());
        assert!(queue.try_send(Command::Leave).is_ok());
        assert_eq!(queue.intents.next().await, CriticalAction::Leave);
        assert!(!receiver.recv().await.unwrap().is_current(&queue.intents));
        assert!(queue.try_send(Command::Session).is_ok());
        assert!(receiver.recv().await.unwrap().is_current(&queue.intents));
        assert!(queue.try_send(Command::Session).is_ok());
        assert!(queue.try_send(Command::Logout).is_ok());
        assert_eq!(queue.intents.next().await, CriticalAction::Logout);
        assert!(!receiver.recv().await.unwrap().is_current(&queue.intents));
    }

    #[tokio::test]
    async fn asynchronous_priority_send_never_waits_for_regular_capacity() {
        let (queue, _receiver) = queue();
        assert!(queue.try_send(Command::Voice).is_ok());
        assert!(queue.send(Command::Leave).await.is_ok());
        assert!(queue.send(Command::Logout).await.is_ok());
        assert_eq!(queue.intents.next().await, CriticalAction::Logout);
    }

    #[tokio::test]
    async fn closed_queue_rejects_priority_without_changing_the_owner_ticket() {
        let (queue, receiver) = queue();
        let original = queue.intents.ticket();
        drop(receiver);
        assert!(queue.try_send(Command::Leave).is_err());
        assert!(queue.send(Command::Logout).await.is_err());
        assert_eq!(queue.intents.ticket(), original);
    }

    #[tokio::test]
    async fn cloned_queue_does_not_require_cloneable_commands_and_preserves_one_mailbox() {
        let (queue, mut receiver) = queue();
        let cloned = queue.clone();
        assert!(cloned.try_send(Command::Session).is_ok());
        assert!(queue.try_send(Command::Voice).is_err());
        assert!(receiver.recv().await.unwrap().is_current(&queue.intents));
        assert!(Arc::ptr_eq(&queue.intents, &cloned.intents));
    }
}
