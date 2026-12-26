use serde_json::{json, Value};
use std::sync::Arc;
use zabor_native::application::account::{Operation, Outcome};
use zabor_native::application::Application;
use zabor_native::auth::Credentials;
use zeroize::Zeroizing;

pub fn admitted(arguments: impl IntoIterator<Item = String>) -> Result<(), &'static str> {
    let arguments: Vec<_> = arguments.into_iter().collect();
    if arguments != ["--account-acceptance"]
        || !std::env::var("ZABOR_CLIENT_SECRET").is_ok_and(|value| !value.trim().is_empty())
    {
        return Err("explicit-account-acceptance-and-client-admission-required");
    }
    let endpoint =
        std::env::var("ZABOR_HYBRID_TEST_SERVER_URL").map_err(|_| "approved-server-required")?;
    let url =
        zabor_native::hub::validate_endpoint(&endpoint).map_err(|_| "invalid-approved-server")?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("approved-https-server-required");
    }
    Ok(())
}

pub async fn run() -> Result<Value, &'static str> {
    let endpoint =
        std::env::var("ZABOR_HYBRID_TEST_SERVER_URL").map_err(|_| "approved-server-required")?;
    let mut reports = Vec::new();
    for label in ["A", "B"] {
        let username = std::env::var(format!("ZABOR_HYBRID_TEST_USER_{label}"))
            .map_err(|_| "test-account-required")?;
        let password = Zeroizing::new(
            std::env::var(format!("ZABOR_HYBRID_TEST_PASSWORD_{label}"))
                .map_err(|_| "test-account-required")?,
        );
        let credentials = Credentials { username, password };
        zabor_native::auth::validate_credentials(&credentials)
            .map_err(|_| "invalid-test-account")?;
        let application = Application::start(
            endpoint.clone(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| panic!("account-acceptance-must-not-capture-media")),
        )
        .map_err(|_| "application-start-failed")?;
        let result = application
            .account(Operation::Authenticate {
                credentials,
                registration: None,
            })
            .await;
        let report = match result {
            Ok(Outcome::SignedIn(data)) if data.valid() => {
                json!({"account":label,"authenticated":true,"channels":data.channels.len(),"friends":data.friends.len(),"requests":data.requests.len(),"invites":data.invites.len()})
            }
            Ok(_) => {
                json!({"account":label,"authenticated":false,"error":"unexpected-authentication-result"})
            }
            Err(error) => json!({"account":label,"authenticated":false,"error":error.to_string()}),
        };
        application
            .shutdown()
            .await
            .map_err(|_| "application-cleanup-incomplete")?;
        reports.push(report);
    }
    Ok(
        json!({"reports":reports,"profiles":"ephemeral-memory-only","captures":false,"recordings":false,"rosterMutations":false,"cleanup":true}),
    )
}

pub fn passed(report: &Value) -> bool {
    report["cleanup"] == true
        && report["reports"].as_array().is_some_and(|reports| {
            reports.len() == 2
                && reports.iter().zip(["A", "B"]).all(|(report, label)| {
                    report["account"] == label && report["authenticated"] == true
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acceptance_requires_both_approved_accounts_and_completed_cleanup() {
        let report = json!({"cleanup":true,"reports":[{"account":"A","authenticated":true},{"account":"B","authenticated":true}]});
        assert!(passed(&report));
        for value in [
            json!({"cleanup":true,"reports":[]}),
            json!({"cleanup":true,"reports":[{"account":"A","authenticated":true}]}),
            json!({"cleanup":true,"reports":[{"account":"A","authenticated":true},{"account":"B","authenticated":false}]}),
            json!({"cleanup":false,"reports":[{"account":"A","authenticated":true},{"account":"B","authenticated":true}]}),
            json!({"cleanup":true,"reports":[{"account":"A","authenticated":true},{"account":"A","authenticated":true}]}),
            Value::Null,
        ] {
            assert!(!passed(&value));
        }
    }
}
