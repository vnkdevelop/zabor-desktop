use std::path::PathBuf;
use std::sync::Arc;
use zabor_native::profile::{Profile, ProfileError};

pub(crate) struct AchievementProfileFixture {
    root: PathBuf,
}

impl AchievementProfileFixture {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub(crate) fn open(&self, generation: u32) -> Result<Arc<Profile>, ProfileError> {
        if generation == 0 {
            return Err(ProfileError::Storage);
        }
        Profile::open(&self.root.join(generation.to_string())).map(Arc::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_profiles_are_isolated_per_fixture_generation_and_never_import_stable_state() {
        let root = tempfile::tempdir().unwrap();
        let fixture =
            AchievementProfileFixture::new(root.path().join("native-achievements-fixture"));
        assert!(fixture.open(0).is_err());
        let first = fixture.open(1).unwrap();
        assert_eq!(
            first.root(),
            root.path()
                .join("native-achievements-fixture/1")
                .canonicalize()
                .unwrap()
        );
        first
            .write_settings(&serde_json::json!({"fixtureOnly":true}))
            .unwrap();
        let second = fixture.open(2).unwrap();
        assert_ne!(first.root(), second.root());
        assert!(second.read_settings().unwrap().get("fixtureOnly").is_none());
        assert!(second.load_session().unwrap().is_none());
    }
}
