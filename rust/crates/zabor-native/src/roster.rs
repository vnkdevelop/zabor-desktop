use crate::auth::{Bootstrap, Channel, ChannelInvite, User};
use crate::hub::{HubConnection, HubError, HubEvent};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind {
    Friend,
    Channel,
}

pub async fn respond_notification(
    hub: &HubConnection,
    kind: NotificationKind,
    id: &str,
    accept: bool,
) -> Result<bool, HubError> {
    Ok(notification_result(hub, kind, id, accept).await? != false)
}

pub async fn respond_notification_confirmed(
    hub: &HubConnection,
    kind: NotificationKind,
    id: &str,
    accept: bool,
) -> Result<bool, HubError> {
    match notification_result(hub, kind, id, accept).await? {
        Value::Bool(true) | Value::Null => Ok(true),
        Value::Bool(false) => Ok(false),
        _ => Err(HubError::Protocol),
    }
}

async fn notification_result(
    hub: &HubConnection,
    kind: NotificationKind,
    id: &str,
    accept: bool,
) -> Result<Value, HubError> {
    if id.is_empty() || id.len() > 128 {
        return Err(HubError::Protocol);
    }
    let target = match (kind, accept) {
        (NotificationKind::Friend, true) => "AcceptFriendRequest",
        (NotificationKind::Friend, false) => "DeclineFriendRequest",
        (NotificationKind::Channel, true) => "AcceptChannelInvite",
        (NotificationKind::Channel, false) => "DeclineChannelInvite",
    };
    hub.invoke(
        target,
        vec![serde_json::json!(id)],
        std::time::Duration::from_secs(20),
    )
    .await
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioState {
    #[serde(alias = "UserId")]
    pub user_id: String,
    #[serde(alias = "IsMuted")]
    pub is_muted: Option<bool>,
    #[serde(alias = "IsDeafened")]
    pub is_deafened: Option<bool>,
    #[serde(alias = "IsServerMuted")]
    pub is_server_muted: Option<bool>,
    #[serde(alias = "IsServerDeafened")]
    pub is_server_deafened: Option<bool>,
    #[serde(alias = "IsSpeaking")]
    pub is_speaking: Option<bool>,
}

impl AudioState {
    pub fn apply(&self, user: &mut User, local: bool) {
        if !local {
            if let Some(value) = self.is_muted {
                user.is_muted = value;
            }
            if let Some(value) = self.is_deafened {
                user.is_deafened = value;
            }
        }
        if let Some(value) = self.is_server_muted {
            user.is_server_muted = value;
        }
        if let Some(value) = self.is_server_deafened {
            user.is_server_deafened = value;
        }
        if let Some(value) = self.is_speaking {
            user.is_speaking = value;
        }
    }
}

pub fn apply_user_event(user: &mut User, event: &HubEvent, local: bool) -> bool {
    let first = event.arguments.first().unwrap_or(&Value::Null);
    match event.target.as_str() {
        "UserUpdated" | "UserJoined" => {
            let Ok(mut updated) = serde_json::from_value::<User>(first.clone()) else {
                return false;
            };
            if updated.id != user.id {
                return false;
            }
            if event.target == "UserJoined" {
                updated.is_online = true;
            }
            if updated.avatar_base64.is_none()
                && (updated.avatar_hash.is_none() || updated.avatar_hash == user.avatar_hash)
            {
                updated.avatar_base64.clone_from(&user.avatar_base64);
                if updated.avatar_hash.is_none() {
                    updated.avatar_hash.clone_from(&user.avatar_hash);
                }
            }
            if local {
                updated.is_muted = user.is_muted;
                updated.is_deafened = user.is_deafened;
            }
            *user = updated;
        }
        "UserStateChanged" => {
            let Ok(state) = serde_json::from_value::<AudioState>(first.clone()) else {
                return false;
            };
            if state.user_id != user.id {
                return false;
            }
            state.apply(user, local);
        }
        "UserLeft" if first.as_str() == Some(&user.id) => {
            user.is_online = false;
            user.current_channel_id = None;
            user.current_call_user_id = None;
            user.is_speaking = false;
            user.is_streaming = false;
            user.stream_quality = None;
            user.allow_remote_control = false;
            if let Some(last_online) = event.arguments.get(1).and_then(Value::as_str) {
                user.last_online = Some(last_online.into());
            }
        }
        "UserSpeaking" if first.as_str() == Some(&user.id) => {
            let Some(speaking) = event.arguments.get(1).and_then(Value::as_bool) else {
                return false;
            };
            user.is_speaking = speaking;
        }
        "UserStartedStreaming" if first.as_str() == Some(&user.id) => {
            let Some(quality) = event.arguments.get(1).and_then(Value::as_str) else {
                return false;
            };
            user.is_streaming = true;
            user.stream_quality = Some(quality.into());
            user.allow_remote_control = quality == "medium" || user.allow_remote_control;
        }
        "UserStoppedStreaming" if first.as_str() == Some(&user.id) => {
            user.is_streaming = false;
            user.stream_quality = None;
            user.allow_remote_control = false;
        }
        _ => return false,
    }
    true
}

pub fn apply_event(data: &mut Bootstrap, event: &HubEvent) -> bool {
    let first = event.arguments.first().unwrap_or(&Value::Null);
    match event.target.as_str() {
        "SyncFullChannelState" => {
            let Ok(mut channels) =
                serde_json::from_value::<BTreeMap<String, Vec<User>>>(first.clone())
            else {
                return false;
            };
            let mut members = BTreeSet::new();
            if channels.iter().any(|(channel, users)| {
                channel.is_empty()
                    || users
                        .iter()
                        .any(|user| user.id.is_empty() || !members.insert(user.id.clone()))
            }) {
                return false;
            }
            let mut existing_avatars: BTreeMap<String, (Option<String>, Option<String>)> =
                BTreeMap::new();
            for existing in std::iter::once(&data.user)
                .chain(data.friends.iter())
                .chain(data.requests.iter())
                .chain(data.channel_users.values().flatten())
                .chain(data.call_user.iter())
            {
                if existing.avatar_base64.is_some() || existing.avatar_hash.is_some() {
                    let entry = existing_avatars
                        .entry(existing.id.clone())
                        .or_insert_with(|| (None, None));
                    if entry.0.is_none() && existing.avatar_base64.is_some() {
                        entry.0.clone_from(&existing.avatar_base64);
                    }
                    if entry.1.is_none() && existing.avatar_hash.is_some() {
                        entry.1.clone_from(&existing.avatar_hash);
                    }
                }
            }
            let mut locations = BTreeMap::new();
            for (channel, users) in &mut channels {
                for user in users {
                    user.current_channel_id = Some(channel.clone());
                    user.current_call_user_id = None;
                    user.is_online = true;
                    if user.avatar_base64.is_none() {
                        if let Some((cached_avatar, cached_hash)) = existing_avatars.get(&user.id) {
                            let hash_matches = match (&user.avatar_hash, cached_hash) {
                                (None, _) => true,
                                (Some(incoming), Some(existing)) => incoming == existing,
                                (Some(_), None) => false,
                            };
                            if hash_matches {
                                user.avatar_base64.clone_from(cached_avatar);
                                if user.avatar_hash.is_none() {
                                    user.avatar_hash.clone_from(cached_hash);
                                }
                            }
                        }
                    }
                    locations.insert(user.id.clone(), channel.clone());
                }
            }
            for user in std::iter::once(&mut data.user)
                .chain(data.friends.iter_mut())
                .chain(data.requests.iter_mut())
            {
                user.current_channel_id = locations.get(&user.id).cloned();
                if user.current_channel_id.is_some() {
                    user.current_call_user_id = None;
                } else {
                    user.is_speaking = false;
                    user.is_streaming = false;
                    user.stream_quality = None;
                    user.allow_remote_control = false;
                }
            }
            data.channel_users = channels;
        }
        "UserAvatarsLoaded" => {
            let Ok(avatars) = serde_json::from_value::<BTreeMap<String, String>>(first.clone())
            else {
                return false;
            };
            if avatars.is_empty() || avatars.len() > 64 {
                return false;
            }
            let mut changed = false;
            visit_users(data, |user, _| {
                if let Some(avatar) = avatars.get(&user.id).filter(|value| !value.is_empty()) {
                    if user.avatar_base64.as_deref() != Some(avatar.as_str()) {
                        user.avatar_base64 = Some(avatar.clone());
                        changed = true;
                    }
                }
            });
            return changed;
        }
        "ChannelCreated" | "ChannelUpdated" => {
            let Ok(channel) = serde_json::from_value::<Channel>(first.clone()) else {
                return false;
            };
            if channel.id.is_empty() {
                return false;
            }
            if let Some(existing) = data.channels.iter_mut().find(|item| item.id == channel.id) {
                *existing = channel;
            } else if event.target == "ChannelCreated" {
                data.channels.push(channel);
            }
        }
        "ChannelDeleted" => {
            let Some(channel) = first.as_str().filter(|id| !id.is_empty()) else {
                return false;
            };
            data.channels.retain(|item| item.id != channel);
            data.channel_users.remove(channel);
            data.invites.retain(|invite| invite.channel_id != channel);
            visit_users(data, |user, _| {
                if user.current_channel_id.as_deref() == Some(channel) {
                    user.current_channel_id = None;
                    user.is_speaking = false;
                }
            });
        }
        "UserJoinedChannel" => {
            let Ok(mut user) = serde_json::from_value::<User>(first.clone()) else {
                return false;
            };
            let Some(channel) = event
                .arguments
                .get(1)
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                return false;
            };
            if user.id.is_empty() {
                return false;
            }
            user.current_channel_id = Some(channel.into());
            user.current_call_user_id = None;
            user.is_online = true;
            if user.avatar_base64.is_none() {
                let cached = std::iter::once(&data.user)
                    .chain(data.friends.iter())
                    .chain(data.requests.iter())
                    .chain(data.channel_users.values().flatten())
                    .chain(data.call_user.iter())
                    .find(|existing| existing.id == user.id && existing.avatar_base64.is_some())
                    .and_then(|existing| {
                        let hash_matches = match (&user.avatar_hash, &existing.avatar_hash) {
                            (None, _) => false,
                            (Some(incoming), Some(cached)) => incoming == cached,
                            (Some(_), None) => false,
                        };
                        hash_matches.then(|| (existing.avatar_base64.clone(), existing.avatar_hash.clone()))
                    });
                if let Some((avatar, hash)) = cached {
                    user.avatar_base64 = avatar;
                    if user.avatar_hash.is_none() {
                        user.avatar_hash = hash;
                    }
                }
            }
            visit_users(data, |existing, _| {
                if existing.id == user.id {
                    *existing = user.clone();
                }
            });
            remove_member(data, &user.id, None);
            data.channel_users
                .entry(channel.into())
                .or_default()
                .push(user);
        }
        "UserLeftChannel" => {
            let (Some(id), Some(channel)) = (
                first.as_str(),
                event.arguments.get(1).and_then(Value::as_str),
            ) else {
                return false;
            };
            if id.is_empty() || channel.is_empty() {
                return false;
            }
            remove_member(data, id, Some(channel));
            visit_users(data, |user, _| {
                if user.id == id && user.current_channel_id.as_deref() == Some(channel) {
                    user.current_channel_id = None;
                    user.is_speaking = false;
                    user.is_streaming = false;
                    user.stream_quality = None;
                    user.allow_remote_control = false;
                }
            });
        }
        "FriendRequestReceived" | "FriendRequestAccepted" | "FriendAdded" => {
            let Ok(user) = serde_json::from_value::<User>(first.clone()) else {
                return false;
            };
            if user.id.is_empty() || user.id == data.user.id {
                return false;
            }
            if event.target == "FriendRequestReceived" {
                if !data.friends.iter().any(|friend| friend.id == user.id) {
                    upsert_user(&mut data.requests, user);
                }
            } else {
                data.requests.retain(|request| request.id != user.id);
                upsert_user(&mut data.friends, user);
            }
        }
        "FriendRemoved" | "UserDeleted" => {
            let Some(id) = first.as_str() else {
                return false;
            };
            data.friends.retain(|friend| friend.id != id);
            if event.target == "UserDeleted" {
                data.requests.retain(|request| request.id != id);
                data.invites.retain(|invite| invite.sender_id != id);
                remove_member(data, id, None);
            }
        }
        "ReceiveChannelInvite" => {
            let Ok(invite) = serde_json::from_value::<ChannelInvite>(first.clone()) else {
                return false;
            };
            if invite.channel_id.is_empty() || invite.sender_id.is_empty() {
                return false;
            }
            if !data
                .invites
                .iter()
                .any(|existing| existing.channel_id == invite.channel_id)
            {
                data.invites.push(invite);
            }
        }
        _ => {
            let mut changed = false;
            visit_users(data, |user, local| {
                changed |= apply_user_event(user, event, local)
            });
            if event.target == "UserLeft" {
                if let Some(id) = first.as_str() {
                    remove_member(data, id, None);
                    changed = true;
                }
            }
            return changed;
        }
    }
    true
}

fn visit_users(data: &mut Bootstrap, mut visit: impl FnMut(&mut User, bool)) {
    let local_id = data.user.id.clone();
    visit(&mut data.user, true);
    for user in data
        .friends
        .iter_mut()
        .chain(data.requests.iter_mut())
        .chain(data.channel_users.values_mut().flatten())
        .chain(data.call_user.iter_mut())
    {
        let local = user.id == local_id;
        visit(user, local);
    }
}

fn remove_member(data: &mut Bootstrap, id: &str, channel: Option<&str>) {
    for (key, users) in &mut data.channel_users {
        if channel.is_none_or(|channel| key == channel) {
            users.retain(|user| user.id != id);
        }
    }
}

fn upsert_user(users: &mut Vec<User>, user: User) {
    if let Some(existing) = users.iter_mut().find(|existing| existing.id == user.id) {
        *existing = user;
    } else {
        users.push(user);
    }
}

pub fn missing_avatar_requests(channels: &BTreeMap<String, Vec<User>>) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    let mut pending = Vec::new();
    for user in channels.values().flatten() {
        if pending.len() >= 32 {
            break;
        }
        if user.avatar_base64.is_some() {
            continue;
        }
        let Some(hash) = user.avatar_hash.as_deref().filter(|value| !value.is_empty()) else {
            continue;
        };
        if !user.id.is_empty() && seen.insert(user.id.clone()) {
            pending.push((user.id.clone(), hash.to_owned()));
        }
    }
    pending
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sync_full_channel_state_preserves_matching_avatar_and_invalidates_changed_hash() {
        let mut data = Bootstrap {
            user: User {
                id: "self".into(),
                avatar_base64: Some("self-avatar".into()),
                avatar_hash: Some("hash-self".into()),
                ..Default::default()
            },
            friends: vec![
                User {
                    id: "peer-keep".into(),
                    avatar_base64: Some("keep-avatar".into()),
                    avatar_hash: Some("hash-v1".into()),
                    ..Default::default()
                },
                User {
                    id: "peer-changed".into(),
                    avatar_base64: Some("old-avatar".into()),
                    avatar_hash: Some("hash-old".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let sync = HubEvent {
            target: "SyncFullChannelState".into(),
            arguments: vec![json!({
                "ch-1": [
                    { "id": "peer-keep", "username": "k", "displayName": "K", "avatarBase64": null, "avatarHash": "hash-v1" },
                    { "id": "peer-changed", "username": "c", "displayName": "C", "avatarBase64": null, "avatarHash": "hash-new" },
                    { "id": "peer-new", "username": "n", "displayName": "N", "avatarBase64": null, "avatarHash": "hash-n" }
                ]
            })],
        };
        assert!(apply_event(&mut data, &sync));
        let members = data.channel_users.get("ch-1").unwrap();
        assert_eq!(members[0].avatar_base64.as_deref(), Some("keep-avatar"));
        assert_eq!(members[1].avatar_base64, None);
        assert_eq!(members[2].avatar_base64, None);

        let missing = missing_avatar_requests(&data.channel_users);
        assert_eq!(
            missing,
            vec![
                ("peer-changed".to_owned(), "hash-new".to_owned()),
                ("peer-new".to_owned(), "hash-n".to_owned()),
            ]
        );

        let loaded = HubEvent {
            target: "UserAvatarsLoaded".into(),
            arguments: vec![json!({
                "peer-changed": "new-avatar",
                "peer-new": "fresh-avatar"
            })],
        };
        assert!(apply_event(&mut data, &loaded));
        let members = data.channel_users.get("ch-1").unwrap();
        assert_eq!(members[1].avatar_base64.as_deref(), Some("new-avatar"));
        assert_eq!(members[2].avatar_base64.as_deref(), Some("fresh-avatar"));
        assert_eq!(data.friends[1].avatar_base64.as_deref(), Some("new-avatar"));
    }
}
