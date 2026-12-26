use crate::rc_guard::{self, Cleanup, Error, Phase};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Context {
    pub account_generation: u32,
    pub view_generation: u32,
    pub owner: String,
}

impl Context {
    pub fn valid(&self) -> bool {
        self.account_generation != 0
            && self.view_generation != 0
            && !self.owner.is_empty()
            && self.owner.len() <= 4096
            && !self.owner.chars().any(char::is_control)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reference {
    pub handle: String,
    pub source_handle: String,
    pub peer: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Input {
    Move { x: f32, y: f32 },
    Mouse { button: u8, down: bool },
    Wheel { vertical: i16, horizontal: i16 },
    Key { vk: u16, down: bool, modifiers: u8 },
}

impl Input {
    pub fn packet(&self) -> Result<zabor_input::Packet, Error> {
        let packet = match *self {
            Self::Move { x, y } => zabor_input::Packet::Move { x, y },
            Self::Mouse { button, down } => zabor_input::Packet::Mouse { button, down },
            Self::Wheel { vertical, horizontal } => zabor_input::Packet::Wheel { vertical, horizontal },
            Self::Key { vk, down, modifiers } => {
                if !rc_guard::safe_key(vk, 0) || modifiers & !15 != 0
                    || (down && !zabor_input::key_safe(vk, modifiers))
                {
                    return Err(Error::Invalid);
                }
                zabor_input::Packet::Key { vk, down, modifiers }
            }
        };
        zabor_input::Packet::parse(&packet.encode()).ok_or(Error::Invalid)
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Operation {
    Start {},
    Input { input: Input },
    Stop {},
    Reset {},
    Confine { confined: bool },
    RevokeHost {},
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Action {
    pub context: Context,
    pub handle: String,
    pub source_handle: String,
    pub sequence: u32,
    pub operation: Operation,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Projection {
    pub context: Context,
    pub revision: u32,
    pub target: Option<Reference>,
    pub phase: &'static str,
    pub host_active: bool,
    pub confined: bool,
    pub cleanup: &'static str,
    pub host: Option<Reference>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Submission {
    pub context: Context,
    pub handle: String,
    pub source_handle: String,
    pub sequence: u32,
    pub kind: &'static str,
}

pub fn phase(value: Phase) -> &'static str {
    match value {
        Phase::Inactive => "inactive",
        Phase::Requesting => "requesting",
        Phase::Accepted => "accepted",
        Phase::Ready => "ready",
        Phase::Releasing => "releasing",
        Phase::Released => "released",
        Phase::Failed => "failed",
    }
}

pub fn cleanup(value: Cleanup) -> &'static str {
    match value {
        Cleanup::Pending => "pending",
        Cleanup::Restored => "restored",
        Cleanup::Failed => "failed",
    }
}
