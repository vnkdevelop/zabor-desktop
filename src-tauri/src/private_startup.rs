use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use zabor_native::profile::{Profile, ProfileError};

pub use crate::account_bridge::Bridge;

#[cfg(not(feature = "hybrid-standard"))]
pub const PROFILE_NAMESPACE: &str = "zabor-desktop-hybrid-private";
#[cfg(feature = "hybrid-standard")]
pub const PROFILE_NAMESPACE: &str = "zabor-desktop-hybrid";
pub const RUNTIME_KIND: &str = if cfg!(feature = "hybrid-standard") { "hybrid-native" } else { "private-native" };
pub const PRODUCTION_ENDPOINT: &str = "https://vnkboltik.ru:8080/zabor_v3";
pub const RUNTIME_GATE: &str = "private-hybrid-runtime-adapters-pending: production-renderer, stream-capture-remote-control, desktop-tray, installed-lifecycle";

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    kind: &'static str,
    startup: &'static str,
    profile_namespace: &'static str,
    credential_storage: &'static str,
}

impl RuntimeInfo {
    pub(super) fn production() -> Self {
        Self {
            kind: RUNTIME_KIND,
            startup: "native-session-resume",
            profile_namespace: PROFILE_NAMESPACE,
            credential_storage: "native-only",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    App,
    Minimized,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Arguments,
    Environment,
    Endpoint,
    ProfileLocked,
    ProfileUnavailable,
    WebviewLocked,
    WebviewUnavailable,
    RuntimeAdaptersPending,
    ClientAdmission,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Arguments => "private-hybrid-startup-arguments-rejected",
            Self::Environment => "private-hybrid-profile-environment-unavailable",
            Self::Endpoint => "private-hybrid-https-endpoint-required",
            Self::ProfileLocked => "private-hybrid-profile-in-use",
            Self::ProfileUnavailable => "private-hybrid-profile-unavailable",
            Self::WebviewLocked => "private-hybrid-webview-in-use",
            Self::WebviewUnavailable => "private-hybrid-webview-unavailable",
            Self::RuntimeAdaptersPending => RUNTIME_GATE,
            Self::ClientAdmission => "private-hybrid-protected-client-admission-required",
        })
    }
}

impl std::error::Error for Error {}

impl Route {
    pub fn parse(arguments: &[String]) -> Result<Self, Error> {
        match arguments {
            [] => Ok(Self::App),
            [argument] if argument == "--minimized" => Ok(Self::Minimized),
            [argument] if argument == "--help" => Ok(Self::Help),
            _ => Err(Error::Arguments),
        }
    }

    #[cfg(windows)]
    pub fn require_runtime(self, admission: Option<&crate::private_admission::Admission>) -> Result<(), Error> {
        match self {
            Self::Help => Ok(()),
            Self::App | Self::Minimized => {
                if !cfg!(feature = "neural-dsp") { return Err(Error::RuntimeAdaptersPending); }
                let admission = admission.ok_or(Error::RuntimeAdaptersPending)?;
                zabor_native::attestation::Attestation::from_private_local(admission.version())
                    .map_err(|_| Error::ClientAdmission)?;
                Ok(())
            }
        }
    }

    #[cfg(not(windows))]
    pub fn require_runtime(self) -> Result<(), Error> {
        match self {
            Self::Help => Ok(()),
            Self::App | Self::Minimized => Err(Error::RuntimeAdaptersPending),
        }
    }
}

pub struct Configuration {
    endpoint: String,
    profile_root: PathBuf,
    webview_root: PathBuf,
}

pub(super) fn absolute_directory(path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|component| match component {
            Component::Prefix(prefix) => matches!(
                prefix.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            ),
            Component::RootDir | Component::Normal(_) => true,
            Component::CurDir | Component::ParentDir => false,
        })
}

impl Configuration {
    pub fn version(&self) -> Result<String, Error> {
        #[cfg(not(feature = "hybrid-standard"))]
        let configuration = include_str!("../tauri.private.conf.json");
        #[cfg(feature = "hybrid-standard")]
        let configuration = include_str!("../tauri.hybrid.conf.json");
        let value: serde_json::Value = serde_json::from_str(configuration).map_err(|_| Error::Environment)?;
        let version = value.get("version").and_then(|value| value.as_str()).ok_or(Error::Environment)?;
        #[cfg(not(feature = "hybrid-standard"))]
        zabor_native::private_update::InstalledState::new(version, 1, 0).map_err(|_| Error::Environment)?;
        #[cfg(feature = "hybrid-standard")]
        if !zabor_native::release::hybrid_version(version) { return Err(Error::Environment); }
        Ok(version.into())
    }

    pub fn production() -> Result<Self, Error> {
        Self::from_environment(PRODUCTION_ENDPOINT)
    }

    pub fn from_environment(endpoint: &str) -> Result<Self, Error> {
        let roaming = std::env::var_os("APPDATA").ok_or(Error::Environment)?;
        let local = std::env::var_os("LOCALAPPDATA").ok_or(Error::Environment)?;
        Self::from_roots(endpoint, Path::new(&roaming), Path::new(&local))
    }

    fn from_roots(endpoint: &str, roaming: &Path, local: &Path) -> Result<Self, Error> {
        if !absolute_directory(roaming) || !absolute_directory(local) {
            return Err(Error::Environment);
        }
        let endpoint = Self::validate_endpoint(endpoint)?;
        let profile_root = roaming.join(PROFILE_NAMESPACE).join("native-profile");
        let webview_root = local.join(PROFILE_NAMESPACE).join("webview");
        if profile_root.starts_with(&webview_root) || webview_root.starts_with(&profile_root) {
            return Err(Error::Environment);
        }
        Ok(Self {
            endpoint,
            profile_root,
            webview_root,
        })
    }

    pub(super) fn validate_endpoint(endpoint: &str) -> Result<String, Error> {
        let server = zabor_native::hub::validate_endpoint(endpoint).map_err(|_| Error::Endpoint)?;
        let host = server.host_str().ok_or(Error::Endpoint)?;
        let loopback = host.trim_end_matches('.') == "localhost"
            || host.trim_end_matches('.').ends_with(".localhost")
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| match address {
                    std::net::IpAddr::V4(address) => {
                        address.is_loopback() || address.is_unspecified()
                    }
                    std::net::IpAddr::V6(address) => {
                        address.is_loopback()
                            || address.is_unspecified()
                            || address.to_ipv4_mapped().is_some_and(|address| {
                                address.is_loopback() || address.is_unspecified()
                            })
                    }
                });
        if endpoint.trim() != endpoint
            || endpoint.chars().any(char::is_control)
            || loopback
            || server.scheme() != "https"
            || server.query().is_some()
            || server.fragment().is_some()
            || !server.username().is_empty()
            || server.password().is_some()
            || server.path() != "/zabor_v3"
        {
            return Err(Error::Endpoint);
        }
        Ok(server.into())
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn profile_root(&self) -> &Path {
        &self.profile_root
    }

    pub fn webview_root(&self) -> &Path {
        &self.webview_root
    }

    pub fn open_profile(&self) -> Result<Arc<Profile>, Error> {
        Profile::open(&self.profile_root)
            .map(Arc::new)
            .map_err(|error| match error {
                ProfileError::Locked => Error::ProfileLocked,
                ProfileError::Storage | ProfileError::Secret => Error::ProfileUnavailable,
            })
    }

    pub fn open_owner(&self) -> Result<crate::persistent_profile::Ownership, Error> {
        crate::persistent_profile::Ownership::open(&self.profile_root, &self.webview_root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).into()).collect()
    }

    #[cfg(windows)]
    fn production_temporary() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("zabor-hybrid-production-startup-")
            .tempdir()
            .unwrap()
    }

    #[test]
    fn private_routes_never_mix_fixture_profile_override_health_or_public_update_arguments() {
        assert_eq!(Route::parse(&[]), Ok(Route::App));
        assert_eq!(Route::parse(&args(&["--minimized"])), Ok(Route::Minimized));
        assert_eq!(Route::parse(&args(&["--help"])), Ok(Route::Help));
        for values in [
            vec!["--minimized", "--minimized"],
            vec!["--help", "--minimized"],
            vec!["--ui-prototype"],
            vec!["--account-fixture"],
            vec!["--achievement-fixture"],
            vec!["--persistent-fixture"],
            vec!["--receiver-probe"],
            vec!["--server", "http://127.0.0.1:8080/zabor_v3"],
            vec!["--profile", "stable"],
            vec!["--developer"],
            vec!["--native-update-health"],
            vec!["--native-establish-baseline"],
            vec!["--updated", "--keep-app-data", "--force-run"],
        ] {
            assert_eq!(Route::parse(&args(&values)), Err(Error::Arguments));
        }
    }

    #[test]
    fn normal_and_minimized_private_routes_fail_before_configuration_or_profile_admission() {
        for route in [Route::App, Route::Minimized] {
            #[cfg(windows)]
            assert_eq!(route.require_runtime(None), Err(Error::RuntimeAdaptersPending));
            #[cfg(not(windows))]
            assert_eq!(route.require_runtime(), Err(Error::RuntimeAdaptersPending));
        }
        #[cfg(windows)]
        assert_eq!(Route::Help.require_runtime(None), Ok(()));
        #[cfg(not(windows))]
        assert_eq!(Route::Help.require_runtime(), Ok(()));
        assert_eq!(Error::RuntimeAdaptersPending.to_string(), RUNTIME_GATE);
        assert_eq!(
            Configuration::validate_endpoint(PRODUCTION_ENDPOINT).unwrap(),
            PRODUCTION_ENDPOINT
        );
    }

    #[test]
    fn private_runtime_identity_has_no_fixture_credentials_health_or_synthetic_media_fields() {
        assert_eq!(
            serde_json::to_value(RuntimeInfo::production()).unwrap(),
            serde_json::json!({
                "kind":RUNTIME_KIND,
                "startup":"native-session-resume",
                "profileNamespace":PROFILE_NAMESPACE,
                "credentialStorage":"native-only"
            })
        );
    }

    #[test]
    fn production_configuration_is_https_only_without_redirect_userinfo_or_fixture_overrides() {
        let root = tempfile::tempdir().unwrap();
        let configuration = Configuration::from_roots(
            "https://example.invalid:8080/zabor_v3",
            root.path(),
            root.path(),
        )
        .unwrap();
        assert_eq!(
            configuration.endpoint(),
            "https://example.invalid:8080/zabor_v3"
        );
        for endpoint in [
            "http://127.0.0.1:1234/zabor_v3",
            "http://example.invalid/zabor_v3",
            "https://127.0.0.1:1234/zabor_v3",
            "https://127.1:1234/zabor_v3",
            "https://[::1]:1234/zabor_v3",
            "https://[::ffff:127.0.0.1]:1234/zabor_v3",
            "https://0.0.0.0:1234/zabor_v3",
            "https://localhost:1234/zabor_v3",
            "https://localhost.:1234/zabor_v3",
            "https://fixture.localhost:1234/zabor_v3",
            " https://example.invalid/zabor_v3",
            "https://example.invalid/zabor_\nv3",
            "https://fixture@example.invalid/zabor_v3",
            "https://example.invalid/zabor_v3?redirect=1",
            "https://example.invalid/zabor_v3#fixture",
            "https://example.invalid/other",
        ] {
            assert!(matches!(
                Configuration::from_roots(endpoint, root.path(), root.path()),
                Err(Error::Endpoint)
            ));
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn fixed_private_native_and_webview_paths_remain_disjoint_without_opening_other_profiles() {
        let root = tempfile::tempdir().unwrap();
        let roaming = root.path().join("roaming");
        let local = root.path().join("local");
        let configuration =
            Configuration::from_roots("https://example.invalid/zabor_v3", &roaming, &local)
                .unwrap();
        assert_eq!(
            configuration.profile_root(),
            roaming.join(PROFILE_NAMESPACE).join("native-profile")
        );
        assert_eq!(
            configuration.webview_root(),
            local.join(PROFILE_NAMESPACE).join("webview")
        );
        assert!(!configuration
            .profile_root()
            .starts_with(configuration.webview_root()));
        assert!(!configuration
            .webview_root()
            .starts_with(configuration.profile_root()));
        assert_ne!(
            PROFILE_NAMESPACE,
            zabor_native::profile::import::BETA_PROFILE
        );
        assert_ne!(PROFILE_NAMESPACE, "zabor-desktop-native-dev");
        assert_ne!(PROFILE_NAMESPACE, "zabor-desktop");
        assert!(!roaming.exists() && !local.exists());
    }

    #[test]
    fn original_private_profile_lock_and_settings_survive_reopen_without_importing_stable_state() {
        let root = tempfile::tempdir().unwrap();
        let stable = root.path().join("zabor-desktop");
        std::fs::create_dir(&stable).unwrap();
        std::fs::write(stable.join("owned-fixture.txt"), b"unchanged").unwrap();
        let configuration =
            Configuration::from_roots("https://example.invalid/zabor_v3", root.path(), root.path())
                .unwrap();
        let profile = configuration.open_profile().unwrap();
        assert!(profile.load_session().unwrap().is_none());
        assert!(matches!(
            configuration.open_profile(),
            Err(Error::ProfileLocked)
        ));
        profile
            .write_settings(&serde_json::json!({"fixtureOnly":true}))
            .unwrap();
        assert!(!configuration.webview_root().exists());
        drop(profile);
        let reopened = configuration.open_profile().unwrap();
        assert_eq!(reopened.read_settings().unwrap()["fixtureOnly"], true);
        assert_eq!(
            std::fs::read(stable.join("owned-fixture.txt")).unwrap(),
            b"unchanged"
        );
        assert_eq!(std::fs::read_dir(&stable).unwrap().count(), 1);
    }

    #[test]
    fn relative_traversing_and_network_roots_are_rejected_before_profile_creation() {
        for base in [
            Path::new("relative"),
            Path::new(r"C:\owned\..\stable"),
            Path::new(r"\\server\share"),
            Path::new(r"\\.\C:\owned"),
        ] {
            assert!(matches!(
                Configuration::from_roots("https://example.invalid/zabor_v3", base, base),
                Err(Error::Environment)
            ));
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn production_bridge_requires_exact_paired_owner_and_retains_empty_native_lifecycle() {
        let root = production_temporary();
        let configuration =
            Configuration::from_roots("https://example.invalid/zabor_v3", root.path(), root.path())
                .unwrap();
        let owner = Arc::new(configuration.open_owner().unwrap());
        let foreign = Configuration::from_roots(
            "https://example.invalid/zabor_v3",
            &root.path().join("foreign"),
            &root.path().join("foreign"),
        )
        .unwrap();
        assert!(crate::account_bridge::Bridge::production(&foreign, owner.clone()).is_err());
        assert!(!foreign.profile_root().exists() && !foreign.webview_root().exists());
        owner
            .profile()
            .write_settings(&serde_json::json!({"language":"ru"}))
            .unwrap();
        std::fs::write(
            owner.webview_root().join("owned-cache.fixture"),
            b"preserved",
        )
        .unwrap();
        let bridge = crate::account_bridge::Bridge::production(&configuration, owner.clone());
        if !cfg!(feature = "neural-dsp") {
            assert!(bridge.is_err());
            drop(owner);
            root.close().unwrap();
            return;
        }
        let bridge = bridge.unwrap();
        assert!(bridge.initialize_startup().await.is_err());
        assert!(bridge.logout().await.is_err());
        let resumed = bridge
            .action(serde_json::json!({"kind":"resume-session","generation":null}))
            .await
            .unwrap();
        assert_eq!(resumed["generation"], 1);
        assert_eq!(resumed["result"]["kind"], "session-resumed");
        assert_eq!(resumed["result"]["data"], serde_json::Value::Null);
        assert_eq!(bridge.logout().await.unwrap()["closed"], true);
        let replacement = bridge
            .action(serde_json::json!({"kind":"resume-session","generation":null}))
            .await
            .unwrap();
        assert_eq!(replacement["generation"], 2);
        assert_eq!(replacement["result"]["data"], serde_json::Value::Null);
        bridge.shutdown().await.unwrap();
        assert!(bridge
            .action(serde_json::json!({"kind":"resume-session","generation":null}))
            .await
            .is_err());
        assert_eq!(owner.profile().read_settings().unwrap()["language"], "ru");
        assert_eq!(
            std::fs::read(owner.webview_root().join("owned-cache.fixture")).unwrap(),
            b"preserved"
        );
        assert!(matches!(
            configuration.open_owner(),
            Err(Error::ProfileLocked)
        ));
        drop(bridge);
        drop(owner);
        drop(configuration.open_owner().unwrap());
        root.close().unwrap();
    }

    #[cfg(all(windows, feature = "neural-dsp"))]
    #[tokio::test]
    async fn unstarted_production_logout_never_fabricates_a_clear_or_authenticates_saved_credentials(
    ) {
        use zabor_native::auth::Credentials;
        use zeroize::Zeroizing;

        let root = production_temporary();
        let configuration =
            Configuration::from_roots("https://example.invalid/zabor_v3", root.path(), root.path())
                .unwrap();
        let owner = Arc::new(configuration.open_owner().unwrap());
        owner
            .profile()
            .save_session(
                "owned-synthetic-owner",
                &Credentials {
                    username: "owned-fixture".into(),
                    password: Zeroizing::new("owned-synthetic-password".into()),
                },
            )
            .unwrap();
        let path = configuration.profile_root().join("session.enc");
        let original = std::fs::read(&path).unwrap();
        let bridge =
            crate::account_bridge::Bridge::production(&configuration, owner.clone()).unwrap();
        assert!(bridge.logout().await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        bridge.shutdown().await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        drop(bridge);
        drop(owner);
        root.close().unwrap();
    }

    #[cfg(all(windows, feature = "neural-dsp"))]
    #[tokio::test]
    async fn production_close_preserves_session_but_explicit_logout_requires_original_durable_clear(
    ) {
        use std::os::windows::fs::OpenOptionsExt;
        use zabor_native::auth::Credentials;
        use zeroize::Zeroizing;

        for outcome in ["close", "logout", "blocked-logout"] {
            let root = production_temporary();
            let configuration = Configuration::from_roots(
                "https://example.invalid/zabor_v3",
                root.path(),
                root.path(),
            )
            .unwrap();
            let owner = Arc::new(configuration.open_owner().unwrap());
            let bridge =
                crate::account_bridge::Bridge::production(&configuration, owner.clone()).unwrap();
            assert_eq!(
                bridge
                    .action(serde_json::json!({"kind":"resume-session","generation":null}))
                    .await
                    .unwrap()["result"]["data"],
                serde_json::Value::Null
            );
            owner
                .profile()
                .save_session(
                    "owned-synthetic-owner",
                    &Credentials {
                        username: "owned-fixture".into(),
                        password: Zeroizing::new("owned-synthetic-password".into()),
                    },
                )
                .unwrap();
            let saved = std::fs::read(configuration.profile_root().join("session.enc")).unwrap();
            match outcome {
                "close" => {
                    bridge.shutdown().await.unwrap();
                    assert_eq!(
                        std::fs::read(configuration.profile_root().join("session.enc")).unwrap(),
                        saved
                    );
                }
                "logout" => {
                    bridge.logout().await.unwrap();
                    assert!(owner.profile().load_session().unwrap().is_none());
                    bridge.shutdown().await.unwrap();
                }
                "blocked-logout" => {
                    let held = std::fs::OpenOptions::new()
                        .read(true)
                        .share_mode(0)
                        .open(configuration.profile_root().join("session.enc"))
                        .unwrap();
                    assert!(bridge.logout().await.is_err());
                    assert!(bridge
                        .action(serde_json::json!({"kind":"resume-session","generation":null}))
                        .await
                        .is_err());
                    drop(held);
                    assert!(bridge.shutdown().await.is_err());
                    assert_eq!(
                        std::fs::read(configuration.profile_root().join("session.enc")).unwrap(),
                        saved
                    );
                }
                _ => unreachable!(),
            }
            assert!(matches!(
                configuration.open_owner(),
                Err(Error::ProfileLocked)
            ));
            drop(bridge);
            drop(owner);
            drop(configuration.open_owner().unwrap());
            root.close().unwrap();
        }
    }
}
