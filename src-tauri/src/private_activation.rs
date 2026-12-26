pub fn is_command(arguments: &[String]) -> bool {
    arguments.first().is_some_and(|argument| matches!(argument.as_str(), "--private-setup" | "--private-check-admission"))
}

pub fn run(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if arguments.len() != 1 || !is_command(arguments) { return Err("private-client-activation-arguments-rejected".into()); }
    let configuration = crate::private_startup::Configuration::production()?;
    let admission = crate::private_admission::Admission::current(&configuration.version()?)?;
    ensure(&admission, arguments[0] == "--private-setup")
}

pub fn ensure(admission: &crate::private_admission::Admission, interactive: bool) -> Result<(), Box<dyn std::error::Error>> {
    use zabor_native::attestation::Attestation;
    if Attestation::from_private_local(admission.version()).is_ok() { return Ok(()); }
    if !interactive { return Err("private-client-admission-setup-required".into()); }
    let result = (|| {
        let (channel, secret) = zabor_desktop_platform::private_activation::prompt()?
            .ok_or("private-client-activation-cancelled")?;
        let signing = Attestation::from_activation(channel, secret, admission.version())?;
        let runtime = tokio::runtime::Runtime::new().map_err(|_| "private-client-activation-runtime-unavailable")?;
        runtime.block_on(async {
            let token = signing.token()?;
            let (connection, _events) = zabor_native::hub::HubConnection::connect(crate::private_startup::PRODUCTION_ENDPOINT, Some(&token))
                .await.map_err(|_| "private-client-activation-server-refused-or-unavailable")?;
            connection.close();
            Ok::<_, &'static str>(())
        })?;
        signing.store_private_local()
    })();
    if let Err(error) = result {
        if error != "private-client-activation-cancelled" { zabor_desktop_platform::private_activation::failed(); }
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_arguments_never_accept_secret_path_channel_or_profile_overrides() {
        for command in ["--private-setup", "--private-check-admission"] {
            assert!(is_command(&[command.into()]));
            assert!(run(&[command.into(), "extra".into()]).is_err());
        }
        assert!(!is_command(&[]));
        assert!(!is_command(&["--private-setup=synthetic".into()]));
        assert!(!is_command(&["--profile".into(), "--private-setup".into()]));
    }
}
