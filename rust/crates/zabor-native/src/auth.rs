use crate::hub::{HubConnection, HubError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use zeroize::Zeroizing;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub username: String,
    pub display_name: String,
    #[serde(default)]
    pub avatar_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_hash: Option<String>,
    #[serde(default)]
    pub avatar_color: String,
    #[serde(default)]
    pub about_me: Option<String>,
    #[serde(default)]
    pub is_online: bool,
    #[serde(default)]
    pub is_muted: bool,
    #[serde(default)]
    pub is_deafened: bool,
    #[serde(default)]
    pub is_server_muted: bool,
    #[serde(default)]
    pub is_server_deafened: bool,
    #[serde(default)]
    pub is_speaking: bool,
    #[serde(default)]
    pub current_channel_id: Option<String>,
    #[serde(default)]
    pub current_call_user_id: Option<String>,
    #[serde(default)]
    pub last_online: Option<String>,
    #[serde(default)]
    pub show_last_online: Option<bool>,
    #[serde(default)]
    pub is_streaming: bool,
    #[serde(default)]
    pub stream_quality: Option<String>,
    #[serde(default)]
    pub allow_remote_control: bool,
    #[serde(
        default,
        alias = "FriendRequestsReceived",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub friend_requests_received: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub owner_id: String,
    #[serde(default)]
    pub max_users: Option<u32>,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChannelInvite {
    pub sender_id: String,
    pub sender_name: String,
    pub channel_id: String,
    pub channel_name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Captcha {
    #[serde(alias = "Id")]
    pub id: String,
    #[serde(rename = "imageBase64", alias = "ImageBase64")]
    pub image: String,
}

#[derive(Clone)]
pub struct Credentials {
    pub username: String,
    pub password: Zeroizing<String>,
}

pub struct Registration {
    pub name: String,
    pub avatar: Option<String>,
    pub color: String,
    pub captcha_id: String,
    pub answer: String,
}

#[derive(Clone)]
pub struct ProfileUpdate {
    pub owner: String,
    pub name: String,
    pub avatar: Option<String>,
    pub color: String,
    pub about: String,
}

impl ProfileUpdate {
    pub fn validate(&self, user: &User) -> Result<(), AuthError> {
        if self.owner.is_empty() || self.owner != user.id {
            return Err(AuthError::Network);
        }
        validate_name(&self.name)?;
        if self.about.encode_utf16().count() > 150 {
            return Err(AuthError::Validation("validation.maxChars"));
        }
        if self
            .avatar
            .as_ref()
            .is_some_and(|avatar| avatar.len() > crate::avatar::MAX_WIRE_BYTES)
        {
            return Err(AuthError::Validation("common.fileTooLarge"));
        }
        if self.color.len() != 7
            || !self.color.starts_with('#')
            || !self.color[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(AuthError::Network);
        }
        Ok(())
    }

    pub fn apply(&self, user: &mut User) {
        user.display_name = self.name.trim().into();
        user.avatar_base64.clone_from(&self.avatar);
        user.avatar_color.clone_from(&self.color);
        user.about_me = Some(self.about.trim().into());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthError {
    Validation(&'static str),
    InvalidPassword,
    Throttled(u64),
    CaptchaRequired,
    CaptchaInvalid,
    CaptchaExpired,
    ClientRejected,
    Network,
}

impl AuthError {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Validation(key) => key,
            Self::InvalidPassword => "validation.invalidPassword",
            Self::Throttled(_) => "validation.authThrottled",
            Self::CaptchaRequired => "validation.captchaRequired",
            Self::CaptchaInvalid => "validation.invalidCaptcha",
            Self::CaptchaExpired => "validation.expiredCaptcha",
            Self::ClientRejected => "main.connection.clientRejectedTitle",
            Self::Network => "validation.connectionError",
        }
    }
}

impl From<HubError> for AuthError {
    fn from(error: HubError) -> Self {
        if let HubError::Server(message) = error {
            if let Some((_, tail)) = message.split_once("ZABOR_AUTH_THROTTLED:") {
                let seconds = tail
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse::<u64>()
                    .unwrap_or(0);
                return Self::Throttled(seconds.div_ceil(60).max(1));
            }
            if message.contains("ZABOR_CLIENT_REJECTED") {
                return Self::ClientRejected;
            }
            if message.contains("CAPTCHA_REQUIRED") {
                return Self::CaptchaRequired;
            }
            if message.contains("CAPTCHA_EXPIRED") {
                return Self::CaptchaExpired;
            }
            if message.contains("CAPTCHA_INVALID") {
                return Self::CaptchaInvalid;
            }
        }
        Self::Network
    }
}

#[derive(Clone, Default)]
pub struct Bootstrap {
    pub user: User,
    pub channels: Vec<Channel>,
    pub friends: Vec<User>,
    pub requests: Vec<User>,
    pub invites: Vec<ChannelInvite>,
    pub audio_settings: Option<Value>,
    pub joke: String,
    pub ice_config: Option<Value>,
    pub channel_users: std::collections::BTreeMap<String, Vec<User>>,
    pub call_user: Option<User>,
}

pub enum LoginOutcome {
    NeedsRegistration,
    SignedIn(Box<Bootstrap>),
}

#[derive(Clone)]
pub struct AuthClient {
    hub: HubConnection,
    language: Option<String>,
}

impl AuthClient {
    pub fn new(hub: HubConnection) -> Self {
        Self {
            hub,
            language: None,
        }
    }

    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = Some(language.into());
        self
    }

    pub async fn check_user_exists(&self, username: &str) -> Result<bool, AuthError> {
        validate_password(username)?;
        self.hub
            .invoke(
                "CheckUserExists",
                vec![json!(username)],
                Duration::from_secs(15),
            )
            .await?
            .as_bool()
            .ok_or(AuthError::Network)
    }

    pub async fn get_user_by_username(&self, username: &str) -> Result<Option<User>, AuthError> {
        if username.is_empty() || username.encode_utf16().count() > 25 {
            return Err(AuthError::Validation("validation.maxChars"));
        }
        let value = self
            .hub
            .invoke(
                "GetUserByUsername",
                vec![json!(username)],
                Duration::from_secs(20),
            )
            .await?;
        if value.is_null() {
            return Ok(None);
        }
        serde_json::from_value(value)
            .map(Some)
            .map_err(|_| AuthError::Network)
    }

    pub async fn update_profile(
        &self,
        update: &ProfileUpdate,
        user: &User,
    ) -> Result<User, AuthError> {
        self.update_profile_with_confirmation(update, user, false)
            .await
    }

    pub async fn update_profile_confirmed(
        &self,
        update: &ProfileUpdate,
        user: &User,
    ) -> Result<User, AuthError> {
        self.update_profile_with_confirmation(update, user, true)
            .await
    }

    async fn update_profile_with_confirmation(
        &self,
        update: &ProfileUpdate,
        user: &User,
        confirmed: bool,
    ) -> Result<User, AuthError> {
        update.validate(user)?;
        let result = self
            .hub
            .invoke(
                "UpdateProfile",
                vec![
                    json!(update.name.trim()),
                    json!(update.avatar),
                    json!(update.color),
                    json!(update.about.trim()),
                ],
                Duration::from_secs(20),
            )
            .await?;
        if confirmed && !matches!(result, Value::Null | Value::Bool(true)) {
            return Err(AuthError::Network);
        }
        let mut user = user.clone();
        update.apply(&mut user);
        Ok(user)
    }

    pub async fn login(&self, credentials: &Credentials) -> Result<LoginOutcome, AuthError> {
        self.login_with_resume(credentials, None).await
    }

    pub async fn login_with_resume(
        &self,
        credentials: &Credentials,
        session: Option<&str>,
    ) -> Result<LoginOutcome, AuthError> {
        self.login_with_resume_if(credentials, session, || true)
            .await
    }

    pub async fn login_with_resume_if(
        &self,
        credentials: &Credentials,
        session: Option<&str>,
        resume_is_current: impl Fn() -> bool,
    ) -> Result<LoginOutcome, AuthError> {
        validate_credentials(credentials)?;
        if session.is_some_and(|session| !crate::call_recovery::valid_session(session)) {
            return Err(AuthError::Network);
        }
        if !self.check_user_exists(&credentials.username).await? {
            return Ok(LoginOutcome::NeedsRegistration);
        }
        let session = session.filter(|_| resume_is_current());
        let mut arguments = vec![
            json!(credentials.username),
            json!(credentials.password.as_str()),
        ];
        if let Some(session) = session {
            arguments.push(json!(session));
        }
        let value = self
            .hub
            .invoke(
                if session.is_some() {
                    "LoginAndResume"
                } else {
                    "Login"
                },
                arguments,
                Duration::from_secs(45),
            )
            .await
            .map_err(|error| {
                let auth_error = AuthError::from(error);
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Auth,
                    "login_err",
                    &format!("resume={} key={}", session.is_some(), auth_error.key()),
                );
                auth_error
            })?;
        if value.is_null() {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Auth,
                "login_err",
                "invalid_password",
            );
            return Err(AuthError::InvalidPassword);
        }
        let user: User = serde_json::from_value(value).map_err(|_| {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Auth,
                "login_err",
                "decode_failed",
            );
            AuthError::Network
        })?;
        let (bootstrap, _) = tokio::join!(
            self.load(user),
            self.hub
                .invoke("EnableCallResume", vec![], Duration::from_secs(3))
        );
        let bootstrap = bootstrap?;
        crate::flight_recorder::global().record(
            crate::flight_recorder::DiagnosticEventKind::Auth,
            "login_ok",
            &format!("resume={}", session.is_some()),
        );
        Ok(LoginOutcome::SignedIn(Box::new(bootstrap)))
    }

    pub async fn captcha(&self) -> Result<Captcha, AuthError> {
        let value = self
            .hub
            .invoke("GetRegistrationCaptcha", vec![], Duration::from_secs(15))
            .await?;
        let challenge: Captcha = serde_json::from_value(value).map_err(|_| AuthError::Network)?;
        if challenge.id.is_empty() || challenge.image.is_empty() {
            return Err(AuthError::Network);
        }
        Ok(challenge)
    }

    pub async fn register(
        &self,
        credentials: &Credentials,
        registration: Registration,
    ) -> Result<Bootstrap, AuthError> {
        validate_credentials(credentials)?;
        validate_name(&registration.name)?;
        if registration.captcha_id.is_empty() || registration.answer.trim().is_empty() {
            return Err(AuthError::CaptchaRequired);
        }
        let value = self
            .hub
            .invoke(
                "Register",
                vec![
                    json!(credentials.username),
                    json!(credentials.password.as_str()),
                    json!(registration.name.trim()),
                    json!(registration.avatar),
                    json!(registration.color),
                    json!(registration.captcha_id),
                    json!(registration.answer.trim()),
                ],
                Duration::from_secs(15),
            )
            .await
            .map_err(|error| {
                let auth_error = AuthError::from(error);
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Auth,
                    "register_err",
                    auth_error.key(),
                );
                auth_error
            })?;
        let user: User = serde_json::from_value(value).map_err(|_| AuthError::Network)?;
        let bootstrap = self.load(user).await?;
        crate::flight_recorder::global().record(
            crate::flight_recorder::DiagnosticEventKind::Auth,
            "register_ok",
            "account_created",
        );
        Ok(bootstrap)
    }

    pub async fn load(&self, user: User) -> Result<Bootstrap, AuthError> {
        if user.id.is_empty() {
            return Err(AuthError::Network);
        }
        let duration = Duration::from_secs(20);
        let tz_offset = local_timezone_offset_minutes();
        let tz_future = async {
            if let Some(offset) = tz_offset {
                let _ = self
                    .hub
                    .invoke("ReportTimeZone", vec![json!(offset)], Duration::from_secs(3))
                    .await;
            }
        };
        let joke_future = async {
            if let Some(language) = self.language.as_deref() {
                match self
                    .hub
                    .invoke("GetJokeOfTheDayLocalized", vec![json!(language)], duration)
                    .await
                {
                    Err(HubError::Server(_)) => {
                        self.hub.invoke("GetJokeOfTheDay", vec![], duration).await
                    }
                    other => other,
                }
            } else {
                self.hub.invoke("GetJokeOfTheDay", vec![], duration).await
            }
        };
        let (roster, settings, joke, ice, _) = tokio::join!(
            self.load_roster(user),
            self.hub.invoke("GetAudioSettings", vec![], duration),
            joke_future,
            self.hub
                .invoke("GetIceServers", vec![], Duration::from_secs(5)),
            tz_future
        );
        let mut data = roster?;
        if !self.hub.is_connected()
            || matches!(settings, Err(HubError::Closed | HubError::Network))
            || matches!(joke, Err(HubError::Closed | HubError::Network))
            || matches!(ice, Err(HubError::Closed | HubError::Network))
        {
            return Err(AuthError::Network);
        }
        data.audio_settings = settings.ok().and_then(|value| {
            value
                .as_str()
                .and_then(|text| serde_json::from_str(text).ok())
        });
        data.joke = joke
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        data.ice_config = ice.ok();
        Ok(data)
    }

    pub async fn load_roster(&self, user: User) -> Result<Bootstrap, AuthError> {
        if user.id.is_empty() {
            return Err(AuthError::Network);
        }
        let duration = Duration::from_secs(20);
        let (channels, friends, requests, invites) = tokio::try_join!(
            self.hub.invoke("GetChannels", vec![], duration),
            self.hub.invoke("GetFriends", vec![], duration),
            self.hub.invoke("GetFriendRequests", vec![], duration),
            self.hub.invoke("GetChannelInvites", vec![], duration),
        )?;
        Ok(Bootstrap {
            user,
            channels: serde_json::from_value(channels).map_err(|_| AuthError::Network)?,
            friends: serde_json::from_value(friends).map_err(|_| AuthError::Network)?,
            requests: serde_json::from_value(requests).map_err(|_| AuthError::Network)?,
            invites: serde_json::from_value(invites).map_err(|_| AuthError::Network)?,
            ..Default::default()
        })
    }
}

#[cfg(windows)]
fn local_timezone_offset_minutes() -> Option<i32> {
    zabor_desktop_platform::clock::local_utc_offset_minutes()
}

#[cfg(not(windows))]
fn local_timezone_offset_minutes() -> Option<i32> {
    None
}

pub fn validate_credentials(credentials: &Credentials) -> Result<(), AuthError> {
    for value in [credentials.username.as_str(), credentials.password.as_str()] {
        if value.encode_utf16().count() < 4 {
            return Err(AuthError::Validation("validation.minChars"));
        }
        if value.encode_utf16().count() > 25 {
            return Err(AuthError::Validation("validation.maxChars"));
        }
        if !value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || b"!@#$%^&*()_+={}[]:;\"'<>,.?/\\|-".contains(&byte)
        }) {
            return Err(AuthError::Validation("validation.latinOnly"));
        }
    }
    Ok(())
}

pub fn validate_password(value: &str) -> Result<(), AuthError> {
    if value.encode_utf16().count() < 4 {
        return Err(AuthError::Validation("validation.minChars"));
    }
    if value.encode_utf16().count() > 25 {
        return Err(AuthError::Validation("validation.maxChars"));
    }
    if !value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || b"!@#$%^&*()_+={}[]:;\"'<>,.?/\\|-".contains(&byte)
    }) {
        return Err(AuthError::Validation("validation.latinOnly"));
    }
    Ok(())
}

pub fn validate_name(value: &str) -> Result<(), AuthError> {
    if value.trim().is_empty() {
        return Err(AuthError::Validation("validation.emptyName"));
    }
    if value.encode_utf16().count() > 20 {
        return Err(AuthError::Validation("validation.maxNameChars"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_and_display_name_validation_match_legacy_limits() {
        let mut credentials = Credentials {
            username: "name".into(),
            password: Zeroizing::new("p@ssword".into()),
        };
        assert_eq!(validate_credentials(&credentials), Ok(()));
        credentials.username = "имяuser".into();
        assert_eq!(
            validate_credentials(&credentials),
            Err(AuthError::Validation("validation.latinOnly"))
        );
        assert_eq!(
            validate_name(&"😀".repeat(11)),
            Err(AuthError::Validation("validation.maxNameChars"))
        );
        assert_eq!(validate_name("Виктор"), Ok(()));
    }

    #[test]
    fn password_validation_matches_credential_rules_without_a_username() {
        assert_eq!(validate_password("abcd"), Ok(()));
        assert_eq!(
            validate_password("abc"),
            Err(AuthError::Validation("validation.minChars"))
        );
        assert_eq!(
            validate_password(&"a".repeat(26)),
            Err(AuthError::Validation("validation.maxChars"))
        );
        assert_eq!(
            validate_password("абвг"),
            Err(AuthError::Validation("validation.latinOnly"))
        );
        assert_eq!(
            validate_password("p@ss word"),
            Err(AuthError::Validation("validation.latinOnly"))
        );
    }

    #[test]
    fn server_errors_are_classified_without_displaying_raw_payloads() {
        assert_eq!(
            AuthError::from(HubError::Server("CAPTCHA_EXPIRED".into())),
            AuthError::CaptchaExpired
        );
        assert_eq!(
            AuthError::from(HubError::Server("ZABOR_AUTH_THROTTLED:30".into())),
            AuthError::Throttled(1)
        );
        assert_eq!(AuthError::from(HubError::Network), AuthError::Network);
    }

    #[test]
    fn profile_updates_enforce_original_owner_utf16_limits_and_preserve_non_profile_state() {
        let mut user = User {
            id: "owner".into(),
            username: "login".into(),
            is_muted: true,
            current_channel_id: Some("channel".into()),
            allow_remote_control: true,
            ..Default::default()
        };
        let update = ProfileUpdate {
            owner: "owner".into(),
            name: " Виктор ".into(),
            avatar: None,
            color: "#C81E70".into(),
            about: " о себе ".into(),
        };
        assert_eq!(update.validate(&user), Ok(()));
        update.apply(&mut user);
        assert_eq!(user.display_name, "Виктор");
        assert_eq!(user.about_me.as_deref(), Some("о себе"));
        assert!(user.is_muted && user.allow_remote_control);
        assert_eq!(user.current_channel_id.as_deref(), Some("channel"));
        assert_eq!(user.username, "login");
        let mut invalid = update.clone();
        invalid.owner = "other".into();
        assert!(invalid.validate(&user).is_err());
        invalid = update.clone();
        invalid.name = "😀".repeat(11);
        assert_eq!(
            invalid.validate(&user),
            Err(AuthError::Validation("validation.maxNameChars"))
        );
        invalid = update.clone();
        invalid.about = "😀".repeat(76);
        assert!(invalid.validate(&user).is_err());
        invalid = update.clone();
        invalid.color = "#123xyZ".into();
        assert!(invalid.validate(&user).is_err());
        invalid = update;
        invalid.avatar = Some("x".repeat(crate::avatar::MAX_WIRE_BYTES + 1));
        assert!(invalid.validate(&user).is_err());
    }

    #[test]
    fn profile_friend_request_indicator_accepts_reference_names_without_changing_empty_wire() {
        for name in ["friendRequestsReceived", "FriendRequestsReceived"] {
            let mut value = json!({"id":"peer","username":"peer","displayName":"Peer"});
            value[name] = json!(["owner"]);
            let user: User = serde_json::from_value(value).unwrap();
            assert_eq!(user.friend_requests_received, ["owner"]);
            assert_eq!(
                serde_json::to_value(user).unwrap()["friendRequestsReceived"],
                json!(["owner"])
            );
        }
        let user = User {
            id: "peer".into(),
            ..Default::default()
        };
        assert!(serde_json::to_value(user)
            .unwrap()
            .get("friendRequestsReceived")
            .is_none());
        assert!(serde_json::from_value::<User>(json!({"id":"peer","username":"peer","displayName":"Peer","friendRequestsReceived":"owner"})).is_err());
    }
}
