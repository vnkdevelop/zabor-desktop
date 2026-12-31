use serde::Serialize;
use std::collections::BTreeSet;
use zabor_native::application::account::{PeerConnection, Presentation};
use zabor_native::application::UiEvent;
use zabor_native::auth::User;

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationState {
    pub channel_id: Option<String>,
    pub call_id: Option<String>,
    pub users: Vec<User>,
    pub accepted: bool,
    pub incoming: Option<Caller>,
    pub peers: Vec<Peer>,
}

#[derive(Clone, Serialize)]
pub struct Peer {
    pub id: String,
    pub connection: PeerConnection,
}

#[derive(Clone, Serialize)]
pub struct Caller {
    pub id: String,
    pub name: String,
}

impl PresentationState {
    pub fn valid(&self) -> bool {
        let id = |id: &str| !id.is_empty() && id.len() <= 4096 && !id.chars().any(char::is_control);
        let mut unique = BTreeSet::new();
        let mut peers = BTreeSet::new();
        self.channel_id.as_ref().is_none_or(|value| id(value))
            && self.call_id.as_ref().is_none_or(|value| id(value))
            && !(self.channel_id.is_some() && self.call_id.is_some())
            && (!self.accepted || self.call_id.is_some())
            && self.users.len() <= 4096
            && self
                .users
                .iter()
                .all(|user| id(&user.id) && unique.insert(&user.id))
            && self
                .incoming
                .as_ref()
                .is_none_or(|caller| id(&caller.id) && caller.name.len() <= 4096)
            && self.peers.len() <= 128
            && self
                .peers
                .iter()
                .all(|peer| id(&peer.id) && peers.insert(&peer.id))
            && ((self.channel_id.is_some() || self.call_id.is_some()) || self.peers.is_empty())
            && self
                .call_id
                .as_ref()
                .is_none_or(|id| self.peers.iter().all(|peer| &peer.id == id))
    }

    pub fn apply(&mut self, event: &UiEvent, account: &Presentation) -> bool {
        match event {
            UiEvent::Voice(id, users) => {
                self.channel_id = (!id.is_empty()).then(|| id.clone());
                self.call_id = if id.is_empty() {
                    users.first().map(|user| user.id.clone())
                } else {
                    None
                };
                self.accepted = id.is_empty() && self.call_id.is_some();
                self.users.clone_from(users);
                for member in &mut self.users {
                    if member.avatar_base64.is_none() {
                        if let Some(existing) = std::iter::once(&account.user)
                            .chain(account.friends.iter())
                            .chain(account.requests.iter())
                            .chain(account.channel_users.values().flatten())
                            .chain(account.call_user.iter())
                            .find(|candidate| {
                                candidate.id == member.id && candidate.avatar_base64.is_some()
                            })
                        {
                            let hash_matches = match (&member.avatar_hash, &existing.avatar_hash) {
                                (None, _) => false,
                                (Some(incoming), Some(cached)) => incoming == cached,
                                (Some(_), None) => false,
                            };
                            if hash_matches {
                                member.avatar_base64.clone_from(&existing.avatar_base64);
                                if member.avatar_hash.is_none() {
                                    member.avatar_hash.clone_from(&existing.avatar_hash);
                                }
                            }
                        }
                    }
                }
                self.incoming = None;
            }
            UiEvent::Calling(id) => {
                if self.call_id.as_ref() != Some(id) {
                    self.accepted = self
                        .incoming
                        .as_ref()
                        .is_some_and(|caller| caller.id == *id);
                    self.users = account
                        .friends
                        .iter()
                        .chain(account.requests.iter())
                        .chain(account.call_user.iter())
                        .find(|user| user.id == *id)
                        .cloned()
                        .into_iter()
                        .collect();
                }
                self.channel_id = None;
                self.call_id = Some(id.clone());
                self.incoming = None;
            }
            UiEvent::IncomingCall(id, name) => {
                self.incoming = Some(Caller {
                    id: id.clone(),
                    name: name.clone(),
                });
            }
            UiEvent::IncomingDismissed => self.incoming = None,
            UiEvent::VoiceEnded => {
                self.channel_id = None;
                self.call_id = None;
                self.users.clear();
                self.accepted = false;
                self.peers.clear();
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zabor_native::auth::Bootstrap;

    #[test]
    fn native_signalling_presentation_never_invents_media_connections_or_generic_success() {
        let account = Presentation::from(&Bootstrap {
            user: User {
                id: "owner".into(),
                ..Default::default()
            },
            friends: vec![User {
                id: "peer".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let mut state = PresentationState::default();
        assert!(!state.apply(&UiEvent::Connected, &account));
        assert!(state.apply(&UiEvent::Calling("peer".into()), &account));
        assert!(!state.accepted);
        assert!(state.apply(
            &UiEvent::Voice(String::new(), account.friends.clone()),
            &account
        ));
        assert!(state.accepted);
        assert!(state.apply(&UiEvent::Calling("peer".into()), &account));
        assert!(state.accepted);
        assert!(state.apply(&UiEvent::VoiceEnded, &account));
        assert!(state.valid());
        assert!(state.call_id.is_none() && state.users.is_empty());
        let serialized = serde_json::to_value(state).unwrap();
        assert!(serialized.get("mediaConnected").is_none());
    }

    #[test]
    fn answering_an_incoming_call_stays_accepted_before_voice_membership_arrives() {
        let account = Presentation::from(&Bootstrap {
            user: User {
                id: "owner".into(),
                ..Default::default()
            },
            friends: vec![User {
                id: "peer".into(),
                username: "peer".into(),
                display_name: "Peer".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let mut state = PresentationState::default();
        assert!(state.apply(&UiEvent::IncomingCall("peer".into(), "Peer".into()), &account));
        assert!(state.accepted == false && state.incoming.is_some());
        assert!(state.apply(&UiEvent::Calling("peer".into()), &account));
        assert!(state.accepted);
        assert_eq!(state.call_id.as_deref(), Some("peer"));
        assert_eq!(state.users.len(), 1);
        assert_eq!(state.users[0].id, "peer");
        assert!(state.incoming.is_none());
        assert!(state.apply(
            &UiEvent::Voice(String::new(), state.users.clone()),
            &account
        ));
        assert!(state.accepted);
    }
}
