use crate::private_startup::{Configuration, PRODUCTION_ENDPOINT};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use zabor_native::critical_intents::CriticalIntents;
use zabor_native::migration::{MigrationCommand, MigrationOperation};
use zabor_native::profile::import::private_journal::{bundle_digest, ApprovedDigests};
use zabor_native::profile::Profile;
use zeroize::Zeroizing;

const IMPORT: &str = "--private-import-profile";
const RECOVER: &str = "--private-recover-profile";
const VALUES: &[&str] = &[
    IMPORT,
    RECOVER,
    "--consent",
    "--request",
    "--scratch",
    "--runtime",
    "--helper",
    "--approved-runtime-bundle",
    "--approved-bundle-sha256",
];
const FLAGS: &[&str] = &["--confirmed-key", "--confirmed-no-identity"];
const RECOVERY: &[&str] = &[
    "publish-stage",
    "confirm-published",
    "abort-stage",
    "finish-rollback",
    "finish-abort",
];

struct Parsed {
    source: Option<String>,
    recovery: Option<String>,
    consent: String,
    request: String,
    scratch: Option<String>,
    runtime: Option<String>,
    helper: Option<String>,
    bundle: Option<String>,
    bundle_digest: Option<String>,
    confirmed_key: bool,
}

pub(super) fn is_command(arguments: &[String]) -> bool {
    arguments
        .iter()
        .any(|argument| matches!(argument.as_str(), IMPORT | RECOVER))
}

fn parse(arguments: &[String]) -> Result<Parsed, String> {
    let mut values = BTreeMap::new();
    let mut flags = BTreeSet::new();
    let mut index = 0;
    while index < arguments.len() {
        let key = arguments[index].as_str();
        if FLAGS.contains(&key) {
            if !flags.insert(key.to_owned()) {
                return Err("private-migration-approval".into());
            }
            index += 1;
            continue;
        }
        if !VALUES.contains(&key) {
            return Err("private-migration-approval".into());
        }
        let value = arguments
            .get(index + 1)
            .filter(|value| !value.is_empty())
            .ok_or("private-migration-approval")?;
        if values.insert(key.to_owned(), value.clone()).is_some() {
            return Err("private-migration-approval".into());
        }
        index += 2;
    }
    let source = values.remove(IMPORT);
    let recovery = values.remove(RECOVER);
    if source.is_some() == recovery.is_some() {
        return Err("private-migration-approval".into());
    }
    let consent = values.remove("--consent").ok_or("private-migration-approval")?;
    let request = values.remove("--request").ok_or("private-migration-approval")?;
    if request.len() != 32
        || !request
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err("private-migration-approval".into());
    }
    if let Some(action) = &recovery {
        if !RECOVERY.contains(&action.as_str()) || consent != *action {
            return Err("private-migration-approval".into());
        }
    } else if consent != "copy-import" {
        return Err("private-migration-approval".into());
    }
    let confirmed_key = flags.remove("--confirmed-key");
    let confirmed_no_identity = flags.remove("--confirmed-no-identity");
    if !flags.is_empty() || confirmed_key == confirmed_no_identity {
        return Err("private-migration-approval".into());
    }
    let scratch = values.remove("--scratch");
    let runtime = values.remove("--runtime");
    let helper = values.remove("--helper");
    let bundle = values.remove("--approved-runtime-bundle");
    let bundle_digest = values.remove("--approved-bundle-sha256");
    if !values.is_empty() || (source.is_some() != scratch.is_some())
        || (scratch.is_some() != runtime.is_some())
        || (runtime.is_some() != helper.is_some())
        || (helper.is_some() != bundle.is_some())
        || (bundle.is_some() != bundle_digest.is_some())
        || (recovery.is_some() && bundle.is_some())
    {
        return Err("private-migration-approval".into());
    }
    Ok(Parsed {
        source,
        recovery,
        consent,
        request,
        scratch,
        runtime,
        helper,
        bundle,
        bundle_digest,
        confirmed_key,
    })
}

fn environment(name: &str) -> Option<Zeroizing<String>> {
    std::env::var(name).ok().map(Zeroizing::new)
}

fn approved(name: &str) -> Result<String, String> {
    let value = environment(name).ok_or("private-migration-approval")?;
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("private-migration-approval".into());
    }
    Ok(value.to_ascii_lowercase())
}

pub(super) fn run(
    arguments: &[String],
    configuration: &Configuration,
    admission: &crate::private_admission::Admission,
) -> Result<Option<Arc<Profile>>, String> {
    let parsed = parse(arguments)?;
    let version = configuration.version().map_err(|error| error.to_string())?;
    if admission.version() != version {
        return Err("private-migration-admission".into());
    }
    crate::private_startup::Route::App
        .require_runtime(Some(admission))
        .map_err(|_| "private-migration-admission")?;
    let runtime_hash = approved("ZABOR_PROFILE_HELPER_TRUSTED_SHA256")?;
    let exporter_hash = approved("ZABOR_PROFILE_EXPORT_TRUSTED_SHA256")?;
    let mut arguments = vec![
        "--parent".to_owned(),
        configuration
            .profile_root()
            .parent()
            .ok_or("private-migration-approval")?
            .display()
            .to_string(),
        "--server".to_owned(),
        PRODUCTION_ENDPOINT.to_owned(),
        "--approved-server".to_owned(),
        PRODUCTION_ENDPOINT.to_owned(),
        "--consent".to_owned(),
        parsed.consent.clone(),
        "--request".to_owned(),
        parsed.request.clone(),
    ];
    if parsed.confirmed_key {
        arguments.push("--confirmed-key".into());
    } else {
        arguments.push("--confirmed-no-identity".into());
    }
    let command = if let Some(source) = &parsed.source {
        let bundle = parsed.bundle.ok_or("private-migration-approval")?;
        let expected = parsed.bundle_digest.ok_or("private-migration-approval")?;
        let computed = bundle_digest(std::path::Path::new(&bundle))
            .map_err(|_| "private-migration-bundle")?;
        if computed != expected.to_ascii_lowercase() {
            return Err("private-migration-bundle".into());
        }
        for (name, value) in [
            ("--import-profile", source.as_str()),
            ("--scratch", parsed.scratch.as_deref().ok_or("private-migration-approval")?),
            ("--runtime", parsed.runtime.as_deref().ok_or("private-migration-approval")?),
            ("--helper", parsed.helper.as_deref().ok_or("private-migration-approval")?),
            ("--approved-runtime-bundle", bundle.as_str()),
        ] {
            arguments.push(name.to_owned());
            arguments.push(value.to_owned());
        }
        let approvals = ApprovedDigests::new(
            &parsed.request,
            &runtime_hash,
            &exporter_hash,
            &computed,
        )
        .map_err(|_| "private-migration-approval")?;
        MigrationCommand::parse(&arguments, environment)
            .and_then(|command| command.into_private(configuration.profile_root(), approvals))
    } else {
        let action = parsed.recovery.ok_or("private-migration-approval")?;
        arguments.push("--recover-profile".into());
        arguments.push(action);
        MigrationCommand::parse(&arguments, environment).and_then(|command| {
            command.into_private_recovery(configuration.profile_root(), &parsed.request)
        })
    }
    .map_err(|error| error.to_string())?;
    let username = environment("ZABOR_PROFILE_USERNAME").ok_or("private-migration-credentials")?;
    let password = environment("ZABOR_PROFILE_PASSWORD").ok_or("private-migration-credentials")?;
    let credentials = zabor_native::auth::Credentials {
        username: username.as_str().to_owned(),
        password,
    };
    let attestation = zabor_native::attestation::Attestation::from_private_local(admission.version())
        .map_err(|_| "private-migration-admission")?
        .token()
        .map_err(|_| "private-migration-admission")?;
    let intents = Arc::new(CriticalIntents::default());
    let mut operation = MigrationOperation::new(command, intents.clone(), intents.ticket())
        .map_err(|error| error.to_string())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|_| "private-migration-runtime")?;
    let authenticated = runtime.block_on(operation.authenticate(credentials, Some(attestation.as_str())));
    let publication = authenticated
        .and_then(|()| operation.execute_for_reuse())
        .map_err(|error| error.to_string());
    let outcome = publication.and_then(|publication| match publication {
        Some(publication) => publication
            .install(&operation, |profile, _ticket| profile)
            .map(Some)
            .map_err(|error| error.to_string()),
        None => Ok(None),
    });
    let closed = runtime.block_on(operation.close());
    closed.map_err(|error| error.to_string())?;
    outcome.map(|profile| profile.map(Arc::new))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).into()).collect()
    }

    fn import(request: &str) -> Vec<String> {
        args(&[
            "--private-import-profile",
            "C:/fixture/source",
            "--consent",
            "copy-import",
            "--request",
            request,
            "--scratch",
            "C:/fixture/scratch",
            "--runtime",
            "C:/fixture/electron.exe",
            "--helper",
            "C:/fixture/exporter.cjs",
            "--approved-runtime-bundle",
            "C:/fixture/bundle",
            "--approved-bundle-sha256",
            "fixture-bundle",
            "--confirmed-no-identity",
        ])
    }

    #[test]
    fn private_command_accepts_only_the_fixed_import_and_recovery_shapes() {
        assert!(parse(&import(&"a".repeat(32))).is_ok());
        for action in RECOVERY.iter().copied() {
            let recovery = args(&[
                "--private-recover-profile",
                action,
                "--consent",
                action,
                "--request",
                &"b".repeat(32),
                "--confirmed-no-identity",
            ]);
            assert!(parse(&recovery).is_ok(), "{action}");
        }
        assert!(is_command(&import(&"a".repeat(32))));
        assert!(is_command(&args(&["--private-recover-profile", "abort-stage"])));
        assert!(!is_command(&args(&["--import-profile", "source"])));
        assert!(!is_command(&args(&["--recover-profile", "abort-stage"])));
    }

    #[test]
    fn private_command_rejects_target_server_credential_and_duplicate_overrides() {
        let request = "a".repeat(32);
        for (name, value) in [
            ("--parent", "C:/anywhere"),
            ("--server", "https://attacker.invalid/zabor_v3"),
            ("--approved-server", "https://attacker.invalid/zabor_v3"),
            ("--password", "fixture"),
            ("--username", "fixture"),
        ] {
            let mut arguments = import(&request);
            arguments.push(name.into());
            arguments.push(value.into());
            assert!(parse(&arguments).is_err(), "{name}");
        }
        let mut duplicate = import(&request);
        duplicate.push("--request".into());
        duplicate.push("c".repeat(32));
        assert!(parse(&duplicate).is_err());
        let mut duplicate = import(&request);
        duplicate.push("--confirmed-no-identity".into());
        assert!(parse(&duplicate).is_err());
    }

    #[test]
    fn private_command_requires_consent_approvals_and_consistent_identity_confirmation() {
        let request = "a".repeat(32);
        let mut wrong = import(&request);
        let consent = wrong.iter().position(|value| value == "--consent").unwrap() + 1;
        wrong[consent] = "rollback".into();
        assert!(parse(&wrong).is_err());
        let mut missing = import(&request);
        let index = missing.iter().position(|value| value == "--approved-bundle-sha256").unwrap();
        missing.drain(index..index + 2);
        assert!(parse(&missing).is_err());
        let mut both = import(&request);
        both.push("--confirmed-key".into());
        assert!(parse(&both).is_err());
        let mut uppercase = import(&request);
        uppercase = uppercase
            .into_iter()
            .map(|value| if value == request { "A".repeat(32) } else { value })
            .collect();
        assert!(parse(&uppercase).is_err());
        let mut wrong_recovery = args(&[
            "--private-recover-profile",
            "abort-stage",
            "--consent",
            "publish-stage",
            "--request",
            &request,
            "--confirmed-no-identity",
        ]);
        assert!(parse(&wrong_recovery).is_err());
        wrong_recovery[3] = "abort-stage".into();
        assert!(parse(&wrong_recovery).is_ok());
    }
}
