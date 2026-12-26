use std::sync::Arc;
use std::time::Duration;
use zabor_native::private_update::runtime::handoff::{self, Receiver};
use zabor_native::private_update::snapshot::VerifiedSnapshot;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);

fn now() -> Result<u64, Box<dyn std::error::Error>> {
    Ok(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs())
}

pub fn run(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [route, descriptor] = arguments else { return Err("private-update-helper-arguments-rejected".into()); };
    if route != "--private-update-handoff" || descriptor.len() > zabor_desktop_platform::install_handoff::MAX_DESCRIPTOR {
        return Err("private-update-helper-arguments-rejected".into());
    }
    zabor_desktop_platform::install_loader::harden_helper_loader()?;
    let receipt = zabor_desktop_platform::install_handoff::Receipt::receive(descriptor)?;
    let trust = crate::private_admission::provisioned_trust()?;
    let configuration = crate::private_startup::Configuration::production()?;
    let helper = VerifiedSnapshot::current(&trust, &configuration.version()?)?;
    helper.require_preentry()?;
    zabor_desktop_platform::install_loader::audit_loaded_modules(helper.pin().root(), &helper.allowed_module_identities()?)?;
    let mut receiver = Receiver::receive(receipt, &trust, helper, now()?)?;
    receiver.acknowledge(HANDSHAKE_TIMEOUT)?;
    receiver.after_original_exit(HANDSHAKE_TIMEOUT, now()?)?;
    let installed = receiver.execute_upgrade(&trust, now()?)?;
    zabor_desktop_platform::install_transaction::launch_installed_client(&installed)?;
    Ok(())
}

pub fn run_health(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [route, descriptor] = arguments else { return Err("private-update-health-arguments-rejected".into()); };
    if route != "--private-update-health" || descriptor.len() > zabor_desktop_platform::install_handoff::MAX_DESCRIPTOR {
        return Err("private-update-health-arguments-rejected".into());
    }
    let probe = zabor_desktop_platform::install_transaction::HealthProbe::receive(descriptor)?;
    let challenge = probe.challenge().clone();
    let configuration = crate::private_startup::Configuration::production()?;
    if configuration.version()? != challenge.target_version { return Err("private-update-health-version-mismatch".into()); }
    let admission = crate::private_admission::Admission::current_for_health(&challenge.target_version)?;
    if admission.seal() != challenge.target_seal { return Err("private-update-health-seal-mismatch".into()); }
    admission.audit_loaded_modules()?;
    let owner = Arc::new(configuration.open_owner()?);
    let bridge = crate::account_bridge::Bridge::production(&configuration, owner)
        .map_err(|_| "private-update-health-account-rejected")?;
    tauri::async_runtime::block_on(bridge.initialize_health_probe())
        .map_err(|_| "private-update-health-account-unavailable")?;
    probe.acknowledge(handoff::health_ack_digest(&challenge.nonce, &challenge.target_seal, &challenge.target_version))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_internal_route_refuses_missing_extra_and_foreign_descriptors_before_client_profile_or_install_admission() {
        for values in [vec![], vec!["--private-update-handoff"], vec!["--private-update-handoff", "5,6,7,8,9", "--minimized"],
            vec!["--minimized", "5,6,7,8,9"]] {
            let values = values.into_iter().map(String::from).collect::<Vec<_>>();
            assert_eq!(run(&values).unwrap_err().to_string(), "private-update-helper-arguments-rejected");
        }
        for values in [vec![], vec!["--private-update-health"], vec!["--private-update-health", "5,6,7,8,9", "--minimized"],
            vec!["--minimized", "5,6,7,8,9"]] {
            let values = values.into_iter().map(String::from).collect::<Vec<_>>();
            assert_eq!(run_health(&values).unwrap_err().to_string(), "private-update-health-arguments-rejected");
        }
        assert!(zabor_native::private_update::snapshot::VerifiedSnapshot::current(
            &crate::private_admission::provisioned_trust().unwrap(), "3.7.2-private.1").is_err());
    }
}
