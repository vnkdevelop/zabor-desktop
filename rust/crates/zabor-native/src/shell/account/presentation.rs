use crate::auth::{Bootstrap, Channel, ChannelInvite, User};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Presentation {
    pub user: User,
    pub channels: Vec<Channel>,
    pub friends: Vec<User>,
    pub requests: Vec<User>,
    pub invites: Vec<ChannelInvite>,
    pub joke: String,
    pub channel_users: BTreeMap<String, Vec<User>>,
    pub call_user: Option<User>,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserStatus {
    pub id: String,
    pub is_online: bool,
    pub is_muted: bool,
    pub is_deafened: bool,
    pub is_server_muted: bool,
    pub is_server_deafened: bool,
    pub is_speaking: bool,
    pub current_channel_id: Option<String>,
    pub current_call_user_id: Option<String>,
    pub last_online: Option<String>,
    pub is_streaming: bool,
    pub stream_quality: Option<String>,
    pub allow_remote_control: bool,
}

impl From<&User> for UserStatus {
    fn from(user: &User) -> Self {
        Self {
            id: user.id.clone(), is_online: user.is_online, is_muted: user.is_muted,
            is_deafened: user.is_deafened, is_server_muted: user.is_server_muted,
            is_server_deafened: user.is_server_deafened, is_speaking: user.is_speaking,
            current_channel_id: user.current_channel_id.clone(), current_call_user_id: user.current_call_user_id.clone(),
            last_online: user.last_online.clone(), is_streaming: user.is_streaming,
            stream_quality: user.stream_quality.clone(), allow_remote_control: user.allow_remote_control,
        }
    }
}

impl UserStatus {
    pub fn apply(&self, user: &mut User) {
        if user.id != self.id { return; }
        user.is_online = self.is_online;
        user.is_muted = self.is_muted;
        user.is_deafened = self.is_deafened;
        user.is_server_muted = self.is_server_muted;
        user.is_server_deafened = self.is_server_deafened;
        user.is_speaking = self.is_speaking;
        user.current_channel_id.clone_from(&self.current_channel_id);
        user.current_call_user_id.clone_from(&self.current_call_user_id);
        user.last_online.clone_from(&self.last_online);
        user.is_streaming = self.is_streaming;
        user.stream_quality.clone_from(&self.stream_quality);
        user.allow_remote_control = self.allow_remote_control;
    }
}

impl From<&Bootstrap> for Presentation {
    fn from(data: &Bootstrap) -> Self {
        Self {
            user: data.user.clone(),
            channels: data.channels.clone(),
            friends: data.friends.clone(),
            requests: data.requests.clone(),
            invites: data.invites.clone(),
            joke: data.joke.clone(),
            channel_users: data.channel_users.clone(),
            call_user: data.call_user.clone(),
        }
    }
}

impl Presentation {
    pub fn apply_status_event(&mut self, event: &crate::hub::HubEvent) -> Option<UserStatus> {
        if !matches!(event.target.as_str(), "UserStateChanged" | "UserSpeaking" | "UserStartedStreaming" | "UserStoppedStreaming") {
            return None;
        }
        let owner = self.user.id.clone();
        let mut status = None;
        for user in std::iter::once(&mut self.user).chain(self.friends.iter_mut())
            .chain(self.requests.iter_mut()).chain(self.channel_users.values_mut().flatten()).chain(self.call_user.iter_mut()) {
            let previous = UserStatus::from(&*user);
            let local = user.id == owner;
            if crate::roster::apply_user_event(user, event, local) {
                let updated = UserStatus::from(&*user);
                if updated != previous && (status.is_none() || local) { status = Some(updated); }
            }
        }
        status
    }

    pub fn valid(&self) -> bool {
        let users = |users: &[User]| {
            let mut ids = std::collections::BTreeSet::new();
            users.len() <= 4096
                && users.iter().all(|user| {
                    !user.id.is_empty() && user.id.len() <= 4096 && ids.insert(&user.id)
                })
        };
        let mut channels = std::collections::BTreeSet::new();
        !self.user.id.is_empty()
            && self.channels.len() <= 4096
            && self
                .channels
                .iter()
                .all(|channel| !channel.id.is_empty() && channels.insert(&channel.id))
            && users(&self.friends)
            && users(&self.requests)
            && self.invites.len() <= 4096
            && self.channel_users.len() <= 4096
            && self.channel_users.values().all(|members| users(members))
            && self.channel_users.values().map(Vec::len).sum::<usize>() <= 4096
    }

    pub fn merge_roster(&mut self, mut fresh: Self) {
        fresh.joke.clone_from(&self.joke);
        fresh.channel_users.clone_from(&self.channel_users);
        fresh
            .channel_users
            .retain(|id, _| fresh.channels.iter().any(|channel| channel.id == *id));
        fresh.call_user.clone_from(&self.call_user);
        *self = fresh;
    }

    pub fn apply_roster_event(&mut self, event: &crate::hub::HubEvent) -> bool {
        if !matches!(
            event.target.as_str(),
            "SyncFullChannelState"
                | "UserAvatarsLoaded"
                | "ChannelCreated"
                | "ChannelUpdated"
                | "ChannelDeleted"
                | "UserJoinedChannel"
                | "UserLeftChannel"
                | "FriendRequestReceived"
                | "FriendRequestAccepted"
                | "FriendAdded"
                | "FriendRemoved"
                | "UserDeleted"
                | "ReceiveChannelInvite"
                | "UserUpdated"
                | "UserJoined"
                | "UserLeft"
                | "UserStateChanged"
                | "UserSpeaking"
                | "UserStartedStreaming"
                | "UserStoppedStreaming"
        ) {
            return false;
        }
        let mut data = Bootstrap {
            user: self.user.clone(),
            channels: self.channels.clone(),
            friends: self.friends.clone(),
            requests: self.requests.clone(),
            invites: self.invites.clone(),
            joke: self.joke.clone(),
            channel_users: self.channel_users.clone(),
            call_user: self.call_user.clone(),
            ..Default::default()
        };
        if !crate::roster::apply_event(&mut data, event) {
            return false;
        }
        *self = Self::from(&data);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn account_projection_is_allowlisted_and_keeps_native_only_config_out_of_serialization() {
        let data = Bootstrap {
            user: User {
                id: "owner".into(),
                username: "fixture".into(),
                display_name: "Fixture".into(),
                ..Default::default()
            },
            ice_config: Some(
                json!({"iceServers":[{"urls":"turn:fixture.invalid","username":"native-only","credential":"fixture-only"}]}),
            ),
            audio_settings: Some(json!({"nativeOnly":"fixture-only"})),
            joke: "fixture".into(),
            ..Default::default()
        };
        let presentation = serde_json::to_value(Presentation::from(&data)).unwrap();
        assert_eq!(presentation["user"]["id"], "owner");
        assert_eq!(presentation["joke"], "fixture");
        let keys: Vec<_> = presentation
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "callUser",
                "channelUsers",
                "channels",
                "friends",
                "invites",
                "joke",
                "requests",
                "user"
            ]
        );
        let serialized = serde_json::to_string(&presentation).unwrap();
        for forbidden in [
            "iceServers",
            "iceConfig",
            "credential",
            "audioSettings",
            "nativeOnly",
            "password",
        ] {
            assert!(!serialized.contains(forbidden));
        }
        assert!(data.ice_config.is_some() && data.audio_settings.is_some());
    }

    #[test]
    fn account_projection_preserves_roster_and_call_presentation_without_native_media_objects() {
        let user = User {
            id: "peer".into(),
            display_name: "Peer".into(),
            ..Default::default()
        };
        let channel = Channel {
            id: "channel".into(),
            name: "Channel".into(),
            owner_id: "owner".into(),
            ..Default::default()
        };
        let data = Bootstrap {
            channels: vec![channel.clone()],
            friends: vec![user.clone()],
            requests: vec![user.clone()],
            channel_users: BTreeMap::from([("channel".into(), vec![user.clone()])]),
            call_user: Some(user.clone()),
            ..Default::default()
        };
        let presentation = Presentation::from(&data);
        assert_eq!(presentation.channels, vec![channel]);
        assert_eq!(presentation.friends, vec![user.clone()]);
        assert_eq!(presentation.requests, vec![user.clone()]);
        assert_eq!(presentation.channel_users["channel"], vec![user.clone()]);
        assert_eq!(presentation.call_user, Some(user));
    }

    #[test]
    fn safe_roster_projection_reuses_original_reducer_without_native_config_or_media_signals() {
        let data = Bootstrap {
            user: User {
                id: "owner".into(),
                username: "owner".into(),
                display_name: "Owner".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut presentation = Presentation::from(&data);
        for (target, arguments) in [
            (
                "ChannelCreated",
                json!([{"id":"channel","name":"Channel","ownerId":"owner","password":"fixture-only"}]),
            ),
            (
                "FriendAdded",
                json!([{"id":"peer","username":"peer","displayName":"Peer","credential":"fixture-only"}]),
            ),
            (
                "UserJoined",
                json!([{"id":"peer","username":"peer","displayName":"Online Peer"}]),
            ),
            (
                "SyncFullChannelState",
                json!([{"channel":[{"id":"peer","username":"peer","displayName":"Peer"}]}]),
            ),
        ] {
            assert!(presentation.apply_roster_event(&crate::hub::HubEvent {
                target: target.into(),
                arguments: arguments.as_array().unwrap().clone()
            }));
        }
        assert!(presentation.valid());
        assert!(presentation.friends[0].is_online);
        assert_eq!(
            presentation.channel_users["channel"][0]
                .current_channel_id
                .as_deref(),
            Some("channel")
        );
        let wire = serde_json::to_string(&presentation).unwrap();
        assert!(!wire.contains("fixture-only"));
        for target in [
            "ReceiveChatRelay",
            "CallAccepted",
            "ReceiveOffer",
            "ReceiveAnswer",
        ] {
            assert!(!presentation.apply_roster_event(&crate::hub::HubEvent {
                target: target.into(),
                arguments: vec![json!({"password":"fixture-only"})]
            }));
        }
        assert!(presentation.apply_roster_event(&crate::hub::HubEvent {
            target: "ChannelDeleted".into(),
            arguments: vec![json!("channel")]
        }));
        assert!(presentation.channels.is_empty() && presentation.channel_users.is_empty());
    }

    #[test]
    fn roster_refresh_preserves_display_context_and_rejects_unbounded_or_duplicate_rows() {
        let data = Bootstrap {
            user: User {
                id: "owner".into(),
                ..Default::default()
            },
            joke: "retained".into(),
            ..Default::default()
        };
        let mut presentation = Presentation::from(&data);
        presentation
            .channel_users
            .insert("removed-channel".into(), Vec::new());
        presentation.merge_roster(Presentation::from(&Bootstrap {
            user: data.user,
            ..Default::default()
        }));
        assert_eq!(presentation.joke, "retained");
        assert!(presentation.channel_users.is_empty());
        let peer = User {
            id: "peer".into(),
            ..Default::default()
        };
        presentation.friends = vec![peer.clone(), peer];
        assert!(!presentation.valid());
    }
}
