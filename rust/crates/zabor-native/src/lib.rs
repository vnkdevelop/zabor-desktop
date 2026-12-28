#![forbid(unsafe_code)]

extern crate self as zabor_native;

#[cfg(all(windows, feature = "native-media"))]
pub mod shell;
#[cfg(all(windows, feature = "native-media"))]
pub use shell as application;
#[cfg(feature = "native-ui")]
pub use zabor_native_ui::*;

pub mod achievement_store;
pub mod achievements;
pub mod attestation;
#[cfg(windows)]
pub mod audio_device;
#[cfg(feature = "native-media")]
pub mod audio_mix;
#[cfg(feature = "native-media")]
pub mod audio_playback;
#[cfg(feature = "native-media")]
pub mod audio_preferences;
pub mod audio_route;
#[cfg(feature = "native-media")]
pub mod audio_runtime;
pub mod audio_settings;
pub mod auth;
pub mod autostart;
pub mod avatar;
pub mod avatar_compress;
pub mod call_recovery;
#[cfg(all(windows, feature = "native-media"))]
pub mod camera;
pub mod chat;
pub mod chat_crypto;
pub mod chat_offline;
pub mod chat_storage;
pub mod chat_store;
#[cfg(feature = "native-media")]
pub mod chat_transport;
pub mod conn_fsm;
pub mod critical_intents;
pub mod dispatch;
pub mod electron_migration;
#[cfg(feature = "native-media")]
pub mod file_grants;
#[cfg(feature = "native-media")]
pub mod file_jobs;
#[cfg(all(feature = "native-media", debug_assertions))]
mod file_trace;
pub mod files;
pub mod flight_recorder;
pub mod hub;
pub mod localization;
pub mod logger;
pub mod manual_gate;
#[cfg(feature = "native-media")]
pub mod media;
pub mod mic_test;
#[cfg(feature = "native-media")]
pub mod mic_test_ui;
#[cfg(feature = "native-media")]
pub mod microphone;
pub mod migration;
pub mod motion;
#[cfg(all(windows, feature = "native-media"))]
pub mod native_audio;
#[cfg(feature = "native-media")]
pub mod picker;
pub mod ping_probe;
pub mod presence;
#[cfg(all(windows, feature = "hybrid-standard"))]
pub mod hybrid_update;
pub mod profile;
pub mod protocol;
#[cfg(test)]
#[path = "../tests/reference/contract.rs"]
mod reference;
pub mod release;
#[cfg(all(windows, feature = "native-media"))]
mod remote_input;
#[cfg(feature = "native-media")]
pub mod remote_viewer;
pub mod roster;
#[cfg(feature = "native-media")]
pub mod screen;
pub mod smart_gate;
#[cfg(windows)]
pub mod startup;
pub mod startup_route;
#[cfg(all(windows, feature = "native-media"))]
pub mod stream_audio;
pub mod strings;
pub mod tray;
pub mod update;
#[cfg(windows)]
pub mod update_helper;
#[cfg(windows)]
pub mod update_host;
#[cfg(windows)]
pub mod update_io;
#[cfg(feature = "native-media")]
pub mod video;
#[cfg(feature = "native-media")]
pub mod voice;
pub mod voice_activity;
pub mod voice_filters;
pub mod voice_session;
pub mod wipe;
