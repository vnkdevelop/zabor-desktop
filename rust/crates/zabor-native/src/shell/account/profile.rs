use crate::auth::{validate_password, AuthError, ProfileUpdate, User};
use serde::Deserialize;
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ProfileAction {
    UpdateProfile {
        #[serde(rename = "displayName")]
        name: String,
        avatar: Option<String>,
        color: String,
        about: String,
    },
    ShowLastOnline {
        show: bool,
    },
    ChangePassword {
        password: Zeroizing<String>,
    },
    DeleteAccount {},
}

impl ProfileAction {
    pub fn validate(&self) -> Result<(), AuthError> {
        match self {
            Self::UpdateProfile {
                name,
                avatar,
                color,
                about,
            } => ProfileUpdate {
                owner: "validation-only".into(),
                name: name.clone(),
                avatar: avatar.clone(),
                color: color.clone(),
                about: about.clone(),
            }
            .validate(&User {
                id: "validation-only".into(),
                ..Default::default()
            }),
            Self::ChangePassword { password } => validate_password(password),
            Self::ShowLastOnline { .. } | Self::DeleteAccount {} => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_actions_reject_unknown_owner_fields_and_invalid_payloads() {
        for value in [
            json!({"kind":"delete-account","owner":"other"}),
            json!({"kind":"show-last-online","show":false,"method":"DeleteMyAccount"}),
            json!({"kind":"update-profile","displayName":"Name","avatar":null,"color":"#123abc","about":"","owner":"other"}),
        ] {
            assert!(serde_json::from_value::<ProfileAction>(value).is_err());
        }
        for action in [
            ProfileAction::UpdateProfile {
                name: " ".into(),
                avatar: None,
                color: "#123abc".into(),
                about: "".into(),
            },
            ProfileAction::UpdateProfile {
                name: "Name".into(),
                avatar: None,
                color: "#123abz".into(),
                about: "".into(),
            },
            ProfileAction::UpdateProfile {
                name: "Name".into(),
                avatar: None,
                color: "#123abc".into(),
                about: "x".repeat(151),
            },
            ProfileAction::ChangePassword {
                password: Zeroizing::new("".into()),
            },
        ] {
            assert!(action.validate().is_err());
        }
    }
}
