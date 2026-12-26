use super::super::{main_session::MainResult, member_actions, UiEvent};
use crate::auth::{AuthClient, AuthError, Channel, User};
use crate::critical_intents::{CriticalIntents, IntentTicket};
use crate::hub::HubConnection;
use crate::roster::{respond_notification_confirmed, NotificationKind};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum RosterAction {
    Refresh {},
    LookupUser {
        username: String,
    },
    CreateChannel {
        name: String,
    },
    RenameChannel {
        id: String,
        name: String,
    },
    QuitChannel {
        id: String,
    },
    SendFriendRequest {
        username: String,
    },
    RespondFriend {
        id: String,
        accept: bool,
    },
    RemoveFriend {
        id: String,
    },
    AcceptInvite {
        id: String,
    },
    DeclineInvite {
        id: String,
    },
    Members {
        id: String,
    },
    Kick {
        id: String,
        target: String,
    },
    ChannelInvite {
        id: String,
        target: String,
        call: bool,
    },
}

pub(in crate::shell) struct Context<'a> {
    pub intents: &'a CriticalIntents,
    pub ticket: IntentTicket,
    pub friends: &'a [String],
    pub channels: &'a [Channel],
    pub current_channel: Option<&'a str>,
}

fn id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}

fn name(value: &str) -> bool {
    !value.trim().is_empty()
        && value.encode_utf16().count() <= 25
        && !value.chars().any(char::is_control)
}

impl RosterAction {
    pub fn valid(&self) -> bool {
        match self {
            Self::Refresh {} => true,
            Self::LookupUser { username } | Self::SendFriendRequest { username } => name(username),
            Self::CreateChannel { name: value } => name(value),
            Self::RenameChannel {
                id: value,
                name: title,
            } => id(value) && name(title),
            Self::QuitChannel { id: value }
            | Self::RespondFriend { id: value, .. }
            | Self::RemoveFriend { id: value }
            | Self::AcceptInvite { id: value }
            | Self::DeclineInvite { id: value }
            | Self::Members { id: value } => id(value),
            Self::Kick { id: value, target }
            | Self::ChannelInvite {
                id: value, target, ..
            } => id(value) && id(target),
        }
    }

    pub(in crate::shell) async fn execute(
        self,
        auth: &AuthClient,
        hub: &HubConnection,
        user: User,
        context: Context<'_>,
    ) -> Result<MainResult, AuthError> {
        if !self.valid() {
            return Err(AuthError::Validation("validation.maxChars"));
        }
        if let Self::ChannelInvite { target, .. } = &self {
            if *target == user.id {
                return Err(AuthError::Network);
            }
        }
        let voice_bound = matches!(self, Self::ChannelInvite { .. });
        let command = match self {
            Self::LookupUser { username } => {
                return auth
                    .get_user_by_username(username.trim())
                    .await
                    .map(MainResult::UserQuery);
            }
            Self::Refresh {} => None,
            Self::CreateChannel { name } => Some(("CreateChannel", vec![json!(name.trim())])),
            Self::RenameChannel { id, name } => Some((
                "UpdateChannel",
                vec![json!({"channelId":id,"name":name.trim()})],
            )),
            Self::QuitChannel { id } => {
                if user.current_channel_id.as_deref() == Some(id.as_str()) {
                    return Err(AuthError::Network);
                }
                Some(("QuitAccessChannel", vec![json!(id)]))
            }
            Self::SendFriendRequest { username } => {
                Some(("SendFriendRequest", vec![json!(username.trim())]))
            }
            Self::RespondFriend { id, accept } => {
                if id == user.id
                    || !respond_notification_confirmed(hub, NotificationKind::Friend, &id, accept)
                        .await
                        .map_err(AuthError::from)?
                {
                    return Err(AuthError::Network);
                }
                None
            }
            Self::AcceptInvite { id } => {
                if !respond_notification_confirmed(hub, NotificationKind::Channel, &id, true)
                    .await
                    .map_err(AuthError::from)?
                {
                    return Err(AuthError::Network);
                }
                None
            }
            Self::DeclineInvite { id } => {
                if !respond_notification_confirmed(hub, NotificationKind::Channel, &id, false)
                    .await
                    .map_err(AuthError::from)?
                {
                    return Err(AuthError::Network);
                }
                None
            }
            Self::RemoveFriend { id } => {
                let request = member_actions::Request::new_in(
                    &user.id,
                    member_actions::Operation::RemoveFriend(id.clone()),
                    context.intents,
                    context.ticket,
                )
                .ok_or(AuthError::Network)?;
                member_actions::execute(
                    &request,
                    hub,
                    &user,
                    context.friends.contains(&id),
                    None,
                    context.intents,
                )
                .await?;
                None
            }
            Self::Members { id } => {
                let channel = match context
                    .channels
                    .iter()
                    .find(|channel| channel.id == id)
                    .cloned()
                {
                    Some(channel) => channel,
                    None => {
                        let channels_value = hub
                            .invoke("GetChannels", vec![], Duration::from_secs(20))
                            .await
                            .map_err(AuthError::from)?;
                        let channels: Vec<Channel> =
                            serde_json::from_value(channels_value).map_err(|_| AuthError::Network)?;
                        channels
                            .into_iter()
                            .find(|channel| channel.id == id)
                            .ok_or(AuthError::Network)?
                    }
                };
                let request = member_actions::Request::new_in(
                    &user.id,
                    member_actions::Operation::Members(channel),
                    context.intents,
                    context.ticket,
                )
                .ok_or(AuthError::Network)?;
                let member_actions::Response::Members(members) = member_actions::execute(
                    &request,
                    hub,
                    &user,
                    false,
                    context.current_channel,
                    context.intents,
                )
                .await?
                else {
                    return Err(AuthError::Network);
                };
                return Ok(MainResult::RosterMembers(members));
            }
            action @ (Self::Kick { .. } | Self::ChannelInvite { .. }) => {
                let id = match &action {
                    Self::Kick { id, .. } | Self::ChannelInvite { id, .. } => id,
                    _ => return Err(AuthError::Network),
                };
                let data = auth.load_roster(user.clone()).await?;
                let channel = data
                    .channels
                    .into_iter()
                    .find(|channel| channel.id == *id)
                    .ok_or(AuthError::Network)?;
                let operation = match action {
                    Self::Kick { target, .. } => {
                        member_actions::Operation::Kick { channel, target }
                    }
                    Self::ChannelInvite { target, call, .. } => {
                        let target = if let Some(friend) =
                            data.friends.into_iter().find(|user| user.id == target)
                        {
                            friend
                        } else if call {
                            let request = member_actions::Request::new_in(
                                &user.id,
                                member_actions::Operation::Members(channel.clone()),
                                context.intents,
                                context.ticket,
                            )
                            .ok_or(AuthError::Network)?;
                            let member_actions::Response::Members(members) =
                                member_actions::execute(
                                    &request,
                                    hub,
                                    &user,
                                    false,
                                    context.current_channel,
                                    context.intents,
                                )
                                .await?
                            else {
                                return Err(AuthError::Network);
                            };
                            members
                                .into_iter()
                                .find(|member| member.id == target)
                                .ok_or(AuthError::Network)?
                        } else {
                            return Err(AuthError::Network);
                        };
                        if !call {
                            if !target.is_online
                                || context.current_channel != Some(channel.id.as_str())
                                || target.id == user.id
                            {
                                return Err(AuthError::Network);
                            }
                            let operation = member_actions::Request::new_in(
                                &user.id,
                                member_actions::Operation::Invite {
                                    channel: channel.clone(),
                                    target: Box::new(target.clone()),
                                },
                                context.intents,
                                context.ticket,
                            )
                            .ok_or(AuthError::Network)?;
                            let result = context
                                .intents
                                .run(
                                    operation.ticket,
                                    operation.scope(),
                                    hub.invoke(
                                        "SendChannelInvite",
                                        vec![
                                            json!(target.id),
                                            json!(channel.id),
                                            json!(channel.name),
                                        ],
                                        Duration::from_secs(20),
                                    ),
                                )
                                .await
                                .ok_or(AuthError::Network)?
                                .map_err(AuthError::from)?;
                            if operation.stop.is_cancelled()
                                || result == false
                                || !matches!(result, Value::Null | Value::Bool(true))
                            {
                                return Err(AuthError::Network);
                            }
                            let data = auth.load_roster(user).await?;
                            if operation.stop.is_cancelled()
                                || !context.intents.is_current(
                                    context.ticket,
                                    crate::critical_intents::IntentScope::Voice,
                                )
                            {
                                return Err(AuthError::Network);
                            }
                            return Ok(MainResult::Event(UiEvent::Data(Box::new(data))));
                        }
                        member_actions::Operation::Invite {
                            channel,
                            target: Box::new(target),
                        }
                    }
                    _ => return Err(AuthError::Network),
                };
                let request = member_actions::Request::new_in(
                    &user.id,
                    operation,
                    context.intents,
                    context.ticket,
                )
                .ok_or(AuthError::Network)?;
                let response = member_actions::execute(
                    &request,
                    hub,
                    &user,
                    false,
                    context.current_channel,
                    context.intents,
                )
                .await?;
                if let member_actions::Response::Members(members) = response {
                    return Ok(MainResult::RosterMembers(members));
                }
                None
            }
        };
        if let Some((method, arguments)) = command {
            let result = hub
                .invoke(method, arguments, Duration::from_secs(20))
                .await
                .map_err(AuthError::from)?;
            let accepted = match method {
                "CreateChannel" => serde_json::from_value::<Channel>(result)
                    .is_ok_and(|channel| id(&channel.id) && channel.owner_id == user.id),
                "SendFriendRequest" | "UpdateChannel" => result == Value::Bool(true),
                _ => matches!(result, Value::Bool(true) | Value::Null),
            };
            if !accepted {
                return Err(AuthError::Network);
            }
        }
        let data = auth.load_roster(user).await?;
        if voice_bound
            && !context
                .intents
                .is_current(context.ticket, crate::critical_intents::IntentScope::Voice)
        {
            return Err(AuthError::Network);
        }
        Ok(MainResult::Event(UiEvent::Data(Box::new(data))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::critical_intents::CriticalIntents;
    use crate::protocol::{encode, Decoder};
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    #[test]
    fn roster_requests_are_allowlisted_strict_and_bounded_without_arbitrary_methods_or_owners() {
        for value in [
            json!({"kind":"refresh","method":"DeleteMyAccount"}),
            json!({"kind":"remove-friend","id":"peer","owner":"other"}),
            json!({"kind":"invoke","target":"CreateChannel"}),
        ] {
            assert!(serde_json::from_value::<RosterAction>(value).is_err());
        }
        for action in [
            RosterAction::CreateChannel { name: " ".into() },
            RosterAction::RenameChannel {
                id: "".into(),
                name: "Channel".into(),
            },
            RosterAction::SendFriendRequest {
                username: "x".repeat(26),
            },
            RosterAction::RemoveFriend {
                id: "peer\n".into(),
            },
        ] {
            assert!(!action.valid());
        }
    }

    #[tokio::test]
    async fn channel_call_invite_rejects_self_and_resolves_non_friend_channel_member() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/zabor_v3", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut http, _) = listener.accept().await.unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                header.push(http.read_u8().await.unwrap());
                assert!(header.len() < 8192);
            }
            let body = json!({"connectionToken":"roster-fixture","negotiateVersion":1,"availableTransports":[{"transport":"WebSockets","transferFormats":["Text"]}]}).to_string();
            http.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            drop(http);
            let (tcp, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(tcp).await.unwrap();
            assert!(socket.next().await.unwrap().unwrap().into_text().unwrap().starts_with("{\"protocol\":\"json\""));
            socket.send(Message::text("{}\u{1e}")).await.unwrap();
            let mut decoder = Decoder::default();
            let mut methods = Vec::new();
            while let Some(Ok(Message::Text(text))) = socket.next().await {
                for request in decoder.push(text.as_bytes()).unwrap() {
                    if request["type"] == 6 {
                        continue;
                    }
                    let method = request["target"].as_str().unwrap().to_string();
                    methods.push(method.clone());
                    let result = match method.as_str() {
                        "GetChannels" => {
                            json!([{"id":"channel","name":"Channel","ownerId":"owner"}])
                        }
                        "GetFriends" | "GetFriendRequests" | "GetChannelInvites" => json!([]),
                        "GetChannelMembersList" => json!([
                            {"id":"peer","username":"peer","displayName":"Peer","isOnline":true}
                        ]),
                        "CallToChannel" => {
                            assert_eq!(request["arguments"], json!(["peer", "channel", "Channel"]));
                            json!(true)
                        }
                        other => panic!("unexpected roster fixture method {other}"),
                    };
                    let reply = json!({"type":3,"invocationId":request["invocationId"],"result":result});
                    socket.send(Message::text(encode(&reply).unwrap())).await.unwrap();
                }
            }
            methods
        });
        let (hub, _events) = HubConnection::connect(&endpoint, None).await.unwrap();
        let auth = AuthClient::new(hub.clone());
        let intents = CriticalIntents::default();
        let ticket = intents.ticket();
        let owner = User {
            id: "owner".into(),
            username: "owner".into(),
            display_name: "Owner".into(),
            current_channel_id: Some("channel".into()),
            ..Default::default()
        };
        let channel = Channel {
            id: "channel".into(),
            name: "Channel".into(),
            owner_id: "owner".into(),
            ..Default::default()
        };
        let self_invite = RosterAction::ChannelInvite {
            id: "channel".into(),
            target: "owner".into(),
            call: true,
        }
        .execute(
            &auth,
            &hub,
            owner.clone(),
            Context {
                intents: &intents,
                ticket,
                friends: &[],
                channels: std::slice::from_ref(&channel),
                current_channel: Some("channel"),
            },
        )
        .await;
        assert!(matches!(self_invite, Err(AuthError::Network)));
        let invited = RosterAction::ChannelInvite {
            id: "channel".into(),
            target: "peer".into(),
            call: true,
        }
        .execute(
            &auth,
            &hub,
            owner,
            Context {
                intents: &intents,
                ticket,
                friends: &[],
                channels: std::slice::from_ref(&channel),
                current_channel: Some("channel"),
            },
        )
        .await;
        assert!(matches!(
            invited,
            Ok(MainResult::Event(UiEvent::Data(data))) if data.channels.iter().any(|channel| channel.id == "channel")
        ));
        hub.close();
        let methods = server.await.unwrap();
        assert_eq!(
            methods
                .iter()
                .filter(|method| method.as_str() == "GetChannelMembersList")
                .count(),
            1
        );
        assert_eq!(
            methods
                .iter()
                .filter(|method| method.as_str() == "CallToChannel")
                .count(),
            1
        );
        assert_eq!(
            methods
                .iter()
                .filter(|method| method.as_str() == "GetChannels")
                .count(),
            2
        );
    }
}
