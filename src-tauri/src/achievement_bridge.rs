use serde::Serialize;
use std::sync::Mutex;
use zabor_native::achievements::{
    AchievementData, AchievementQuery, AchievementTarget, AchievementsView, HiddenCatalog,
    HiddenPersistence, MAX_HIDDEN,
};
use zabor_native::application::app_ui::{AchievementResult, Event};
use zabor_native::application::Application;
use zabor_native::profile::ProfileError;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Proposal {
    pub revision: u32,
    pub user_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Presentation {
    pub revision: u32,
    pub user_id: Option<String>,
    pub available: bool,
    pub data: Option<AchievementData>,
}

struct Pending {
    result: Box<AchievementResult>,
    plan: HiddenPersistence,
    acknowledge: tokio::sync::oneshot::Sender<Option<HiddenCatalog>>,
}

#[derive(Default)]
struct State {
    owner: String,
    revision: u32,
    view: AchievementsView,
    catalog: Option<HiddenCatalog>,
    pending: Option<Pending>,
    direct: Option<Box<AchievementResult>>,
    stored: Option<(
        AchievementQuery,
        Result<Option<HiddenCatalog>, ProfileError>,
    )>,
    failed: bool,
}

#[derive(Default)]
pub(crate) struct Controller {
    state: Mutex<State>,
}

fn target(query: &AchievementQuery) -> Option<String> {
    match query.target() {
        AchievementTarget::Own => None,
        AchievementTarget::Peer(id) => Some(id.clone()),
    }
}

impl Controller {
    pub(crate) fn begin(
        &self,
        application: &Application,
        owner: &str,
        revision: u32,
        user_id: Option<String>,
    ) -> Result<AchievementQuery, &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "achievement-state-unavailable")?;
        if revision == 0 || revision <= state.revision || application.stop_token().is_cancelled() {
            return Err("stale-achievement");
        }
        let query = state
            .view
            .begin(
                application.intents(),
                application.intents().ticket(),
                owner,
                user_id
                    .map(AchievementTarget::Peer)
                    .unwrap_or(AchievementTarget::Own),
            )
            .map_err(|_| "invalid-request")?;
        if state.owner != owner {
            state.catalog = None;
        }
        state.owner = owner.into();
        state.revision = revision;
        state.pending = None;
        state.direct = None;
        state.stored = None;
        state.failed = false;
        Ok(query)
    }

    pub(crate) fn stage(
        &self,
        owner: &str,
        event: Event,
    ) -> Result<Option<Proposal>, &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "achievement-state-unavailable")?;
        let Some(query) = state
            .view
            .query()
            .cloned()
            .filter(|query| query.owner() == owner && query.alive())
        else {
            return Ok(None);
        };
        match event {
            Event::Achievements(result) if result.query == query => {
                if state.direct.is_some() {
                    return Err("achievement-result-overflow");
                }
                state.direct = Some(result);
            }
            Event::AchievementsStored {
                query: completed,
                result,
            } if completed == query => {
                if state.stored.is_some() {
                    return Err("achievement-result-overflow");
                }
                state.stored = Some((completed, result));
            }
            Event::AchievementProposal {
                result,
                plan,
                acknowledge,
            } if result.query == query => {
                if state.pending.is_some() {
                    return Err("achievement-proposal-overflow");
                }
                state.pending = Some(Pending {
                    result,
                    plan,
                    acknowledge,
                });
                return Ok(Some(Proposal {
                    revision: state.revision,
                    user_id: target(&query),
                }));
            }
            _ => {}
        }
        Ok(None)
    }

    pub(crate) fn acknowledge(
        &self,
        application: &Application,
        owner: &str,
        revision: u32,
        accept: bool,
    ) -> Result<bool, &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "achievement-state-unavailable")?;
        if revision != state.revision
            || state.owner != owner
            || application.stop_token().is_cancelled()
        {
            return Ok(false);
        }
        let Some(pending) = state.pending.take() else {
            return Ok(false);
        };
        let accepted = if accept
            && state.view.query() == Some(&pending.result.query)
            && state.view.accept(
                application.intents(),
                &pending.result.query,
                pending.result.result,
            ) {
            state.catalog = pending.result.catalog;
            state.failed |= pending.result.storage_failed;
            pending
                .plan
                .commit_if_current(application.intents(), &state.view)
        } else {
            None
        };
        let committed = accepted.is_some();
        state.failed |= !committed;
        let _ = pending.acknowledge.send(accepted);
        Ok(committed)
    }

    pub(crate) fn close(&self, owner: &str, revision: u32) -> Result<bool, &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "achievement-state-unavailable")?;
        if state.owner != owner || state.revision != revision {
            return Ok(false);
        }
        state.view.close();
        state.pending = None;
        state.direct = None;
        state.stored = None;
        Ok(true)
    }

    pub(crate) fn close_all(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.view.close();
            state.pending = None;
            state.direct = None;
            state.stored = None;
            state.catalog = None;
            state.owner.clear();
        }
    }

    pub(crate) fn commit<T>(
        &self,
        application: &Application,
        owner: &str,
        revision: u32,
        query: &AchievementQuery,
        accepted: impl FnOnce() -> T,
    ) -> Option<T> {
        let state = self.state.lock().ok()?;
        if state.owner != owner
            || state.revision != revision
            || state.view.query() != Some(query)
            || !query.alive()
            || application.stop_token().is_cancelled()
        {
            return None;
        }
        application.intents().commit(
            query.ticket(),
            zabor_native::critical_intents::IntentScope::Session,
            accepted,
        )
    }

    pub(crate) fn presentation(
        &self,
        application: &Application,
        owner: &str,
        revision: u32,
        query: &AchievementQuery,
        settled: bool,
    ) -> Result<Presentation, &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "achievement-state-unavailable")?;
        if state.owner != owner
            || state.revision != revision
            || state.view.query() != Some(query)
            || !query.alive()
            || application.stop_token().is_cancelled()
            || !application.intents().is_current(
                query.ticket(),
                zabor_native::critical_intents::IntentScope::Session,
            )
        {
            return Err("achievement-closed");
        }
        if let Some(result) = state.direct.take() {
            if result.query == *query
                && state
                    .view
                    .accept(application.intents(), &result.query, result.result)
            {
                if matches!(query.target(), AchievementTarget::Own) {
                    state.catalog = result.catalog;
                }
                state.failed |= result.storage_failed;
            }
        }
        if let Some((completed, result)) = state.stored.take() {
            if completed == *query {
                match result {
                    Ok(Some(catalog)) => state.catalog = Some(catalog),
                    Err(_) => state.failed = true,
                    _ => {}
                }
            }
        }
        let mut data = state
            .view
            .data()
            .filter(|_| settled && !state.failed && state.view.error().is_none())
            .cloned();
        if let (Some(data), Some(catalog), AchievementTarget::Own) =
            (&mut data, &state.catalog, query.target())
        {
            for id in &data.unlocked_ids {
                if !data
                    .unlocked_hidden_defs
                    .iter()
                    .any(|definition| definition.id == *id)
                {
                    if let Some(definition) = catalog.definition(owner, id) {
                        data.unlocked_hidden_defs.push(definition.clone());
                    }
                }
            }
            if data.unlocked_hidden_defs.len() > MAX_HIDDEN {
                return Err("achievement-unavailable");
            }
        }
        if serde_json::to_vec(&data)
            .map_err(|_| "achievement-unavailable")?
            .len()
            > 512 * 1024
        {
            return Err("achievement-unavailable");
        }
        Ok(Presentation {
            revision,
            user_id: target(query),
            available: data.is_some(),
            data,
        })
    }
}

#[cfg(test)]
#[path = "achievement_bridge_tests.rs"]
mod tests;
