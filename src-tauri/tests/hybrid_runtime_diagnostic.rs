#![cfg(feature = "account-bridge")]

use std::sync::Arc;
use std::time::Duration;
use zabor_native::application::account::{Operation, Outcome, RosterAction, VoiceAction};
use zabor_native::application::{Application, UiEvent};
use zabor_native::auth::Credentials;
use zeroize::Zeroizing;

#[tokio::test]
#[ignore]
async fn real_standard_runtime_diagnostic() {
    let root = tempfile::Builder::new().prefix("hybrid-contract-1123-")
        .tempdir().unwrap();
    let profile = Arc::new(zabor_native::profile::Profile::open(root.path()).unwrap());
    let app = Application::start_with_admission_version(
        std::env::var("ZABOR_HYBRID_TEST_SERVER_URL").unwrap(), Some(profile.clone()),
        Arc::new(|event| {
            let mut event = &event;
            loop {
                match event {
                    UiEvent::Guarded(_, _, inner) | UiEvent::PeerGuarded(_, inner) => event = inner,
                    _ => break,
                }
            }
            let kind = match event {
                UiEvent::Disconnected => "disconnected",
                UiEvent::Voice(_, _) => "voice",
                UiEvent::VoiceEnded => "voice-ended",
                UiEvent::Error(_) => "error",
                UiEvent::Hub(event) => event.target.as_str(),
                _ => return,
            };
            eprintln!("diagnostic-event: {kind}");
        }), Arc::new(|_| {}), None, "3.7.2-beta.hybrid.1"
    ).unwrap();
    assert!(matches!(app.account(Operation::Connect).await.unwrap(), Outcome::Connected));
    let data = match app.account(Operation::Authenticate { credentials: Credentials {
        username: std::env::var("ZABOR_HYBRID_TEST_USER_A").unwrap(),
        password: Zeroizing::new(std::env::var("ZABOR_HYBRID_TEST_PASSWORD_A").unwrap()),
    }, registration: None }).await.unwrap() {
        Outcome::SignedIn(data) => data,
        _ => panic!("login failed"),
    };
    eprintln!("diagnostic-login: channels={}", data.channels.len());
    let id = data.channels.last().unwrap().id.clone();
    match app.account(Operation::Roster(RosterAction::Members { id: id.clone() })).await {
        Ok(Outcome::Members(users)) => eprintln!("diagnostic-members: {}", users.len()),
        Err(error) => eprintln!("diagnostic-members-error: {error}"),
        _ => panic!("invalid members result"),
    }
    match app.account(Operation::Voice(VoiceAction::Join { id })).await {
        Ok(Outcome::Voice(_)) => eprintln!("diagnostic-join: voice-result"),
        Err(error) => eprintln!("diagnostic-join-error: {error}"),
        _ => panic!("invalid voice result"),
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    eprintln!("diagnostic-stopped: {}", app.stop_token().is_cancelled());
    eprintln!("diagnostic-refresh: {}", app.account(Operation::Roster(RosterAction::Refresh {})).await.is_ok());
    eprintln!("diagnostic-shutdown: {:?}", app.shutdown().await);
    drop(app);
    drop(profile);
    root.close().unwrap();
}
