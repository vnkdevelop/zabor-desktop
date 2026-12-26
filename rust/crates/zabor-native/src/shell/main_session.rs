use super::{AuthClient, AuthError, Command, Credentials, LoginOutcome, UiEvent};
use std::time::Duration;
use zabor_native::auth::User;
use zabor_native::hub::HubConnection;
use zabor_native::roster::{respond_notification, NotificationKind};

pub(super) enum MainResult {
    UserExists(bool),
    UserQuery(Option<User>),
    RosterMembers(Vec<User>),
    Authentication(LoginOutcome, Credentials),
    PasswordChanged(Credentials),
    Event(UiEvent),
    Profile(super::UserProfileResult),
}

pub(super) fn is_session_command(command: &Command) -> bool {
    matches!(
        command,
        Command::CheckUserExists(_)
            | Command::Roster(_)
            | Command::Authenticate { .. }
            | Command::Captcha
            | Command::Modal { .. }
            | Command::UpdateProfile(..)
            | Command::LookupProfile(..)
            | Command::ProfileAddFriend(..)
            | Command::Achievements(..)
            | Command::MemberAction(..)
            | Command::SetShowLastOnline(..)
            | Command::ChangePassword(..)
            | Command::DeleteAccount
            | Command::Notification(
                NotificationKind::Friend | NotificationKind::Channel,
                _,
                false
            )
            | Command::Notification(NotificationKind::Friend, _, true)
    )
}

pub(super) async fn achievements(
    query: zabor_native::achievements::AchievementQuery,
    connection: &HubConnection,
    user: Option<&User>,
    intents: &zabor_native::critical_intents::CriticalIntents,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<MainResult, AuthError> {
    use zabor_native::achievements::AchievementError;
    let result = if user.is_some_and(|user| user.id == query.owner()) {
        zabor_native::achievements::load(connection, intents, stop, &query).await
    } else {
        Err(AchievementError::Cancelled)
    };
    Ok(MainResult::Event(UiEvent::App(
        super::app_ui::Event::Achievements(Box::new(super::app_ui::AchievementResult {
            query,
            result,
            catalog: None,
            storage_failed: false,
        })),
    )))
}

pub(super) async fn compute(
    command: Command,
    auth: &AuthClient,
    connection: &HubConnection,
    user: Option<User>,
) -> Result<MainResult, AuthError> {
    compute_account(command, auth, connection, user, false).await
}

pub(super) async fn compute_account(
    command: Command,
    auth: &AuthClient,
    connection: &HubConnection,
    user: Option<User>,
    confirmed: bool,
) -> Result<MainResult, AuthError> {
    match command {
        Command::CheckUserExists(username) => auth
            .check_user_exists(&username)
            .await
            .map(MainResult::UserExists),
        Command::Authenticate {
            credentials,
            registration,
        } => {
            let outcome = match registration {
                Some(registration) => auth
                    .register(&credentials, registration)
                    .await
                    .map(|data| LoginOutcome::SignedIn(Box::new(data))),
                None => auth.login(&credentials).await,
            }?;
            Ok(MainResult::Authentication(outcome, credentials))
        }
        Command::Captcha => auth
            .captcha()
            .await
            .map(|captcha| MainResult::Event(UiEvent::Captcha(captcha))),
        Command::LookupProfile(query) => {
            let result = if user.as_ref().is_some_and(|user| user.id == query.owner)
                && query.id != query.owner
            {
                tokio::select! {
                    biased;
                    _ = query.stop.cancelled() => Err(AuthError::Network),
                    result = auth.get_user_by_username(&query.username) => result,
                }
            } else {
                Err(AuthError::Network)
            };
            Ok(MainResult::Event(UiEvent::ProfileLookup(query, result)))
        }
        Command::ProfileAddFriend(query) => {
            let sent = if user.as_ref().is_some_and(|user| user.id == query.owner)
                && query.id != query.owner
            {
                tokio::select! {
                    biased;
                    _ = query.stop.cancelled() => false,
                    result = connection.invoke("SendFriendRequest", vec![serde_json::json!(query.username)], Duration::from_secs(20)) => matches!(result, Ok(serde_json::Value::Bool(true))),
                }
            } else {
                false
            };
            Ok(MainResult::Event(UiEvent::ProfileFriendResult(query, sent)))
        }
        Command::UpdateProfile(update, query) => {
            let user = user.ok_or(AuthError::Network)?;
            let result = tokio::select! {
                biased;
                _ = query.stop.cancelled() => return Err(AuthError::Network),
                result = async {
                    if confirmed { auth.update_profile_confirmed(&update, &user).await }
                    else { auth.update_profile(&update, &user).await }
                } => result,
            }?;
            if !query.alive() {
                return Err(AuthError::Network);
            }
            Ok(MainResult::Profile(super::UserProfileResult {
                user: result,
                query,
            }))
        }
        Command::Notification(kind, id, accept) => {
            if !respond_notification(connection, kind, &id, accept)
                .await
                .map_err(AuthError::from)?
            {
                return Err(AuthError::Network);
            }
            Ok(MainResult::Event(UiEvent::NotificationResolved(
                kind, id, accept,
            )))
        }
        Command::SetShowLastOnline(show) => {
            let result = async {
                user.ok_or(AuthError::Network)?;
                if confirmed {
                    connection.set_show_last_online_confirmed(show).await
                } else {
                    connection.set_show_last_online(show).await
                }
                .map_err(AuthError::from)
            }
            .await;
            Ok(MainResult::Event(match result {
                Ok(()) => UiEvent::ShowLastOnline(show),
                Err(error) => UiEvent::ShowLastOnlineFailed(error),
            }))
        }
        Command::ChangePassword(password) => {
            let result = async {
                let user = user.ok_or(AuthError::Network)?;
                zabor_native::auth::validate_password(&password)?;
                if !connection
                    .update_user_password(&password)
                    .await
                    .map_err(AuthError::from)?
                {
                    return Err(AuthError::Validation(
                        "settings.privacy.changePasswordFailed",
                    ));
                }
                Ok(Credentials {
                    username: user.username,
                    password,
                })
            }
            .await;
            Ok(match result {
                Ok(credentials) => MainResult::PasswordChanged(credentials),
                Err(error) => MainResult::Event(UiEvent::PasswordFailed(error)),
            })
        }
        Command::DeleteAccount => {
            let result = async {
                user.ok_or(AuthError::Network)?;
                if !connection
                    .delete_my_account()
                    .await
                    .map_err(AuthError::from)?
                {
                    return Err(AuthError::Validation(
                        "settings.privacy.deleteAccountFailed",
                    ));
                }
                Ok(())
            }
            .await;
            Ok(MainResult::Event(UiEvent::DeleteAccountResult(result)))
        }
        Command::Modal { kind, value } => {
            let target = if kind == 1 {
                "CreateChannel"
            } else {
                "SendFriendRequest"
            };
            if value.trim().is_empty() || value.encode_utf16().count() > 25 {
                return Err(AuthError::Validation("validation.maxChars"));
            }
            connection
                .invoke(
                    target,
                    vec![serde_json::json!(value.trim())],
                    Duration::from_secs(20),
                )
                .await
                .map_err(AuthError::from)?;
            let user = user.ok_or(AuthError::Network)?;
            auth.load(user)
                .await
                .map(|data| MainResult::Event(UiEvent::Data(Box::new(data))))
        }
        _ => unreachable!(),
    }
}
