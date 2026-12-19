//! Action and vote windows: per-player slots, stakes proposals, votes,
//! and early-close rules. Pure domain: no clocks, no I/O.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::dice::{DiceExpression, RollResult};
use crate::model::{CampaignId, UserId};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    Action,
    Vote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowPreset {
    LiveEvening15m,
    Fast2h,
    Standard12h,
    Relaxed24h,
}

impl WindowPreset {
    #[must_use]
    pub const fn duration_secs(&self) -> u64 {
        match self {
            Self::LiveEvening15m => 15 * 60,
            Self::Fast2h => 2 * 60 * 60,
            Self::Standard12h => 12 * 60 * 60,
            Self::Relaxed24h => 24 * 60 * 60,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowStatus {
    Open,
    Closing,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RollOutcome {
    CriticalSuccess,
    FullSuccess,
    PartialSuccess,
    Failure,
}

impl RollOutcome {
    #[must_use]
    pub const fn is_success(self) -> bool {
        !matches!(self, Self::Failure)
    }

    #[must_use]
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::CriticalSuccess => "Критический успех",
            Self::FullSuccess => "Успех",
            Self::PartialSuccess => "Успех с ценой",
            Self::Failure => "Провал",
        }
    }
}

/// Classify a d20 roll against `dc` into 4 transparent outcomes.
/// - `CriticalSuccess`: natural 20 or `total >= dc + 5`
/// - `FullSuccess`: `dc <= total < dc + 5` (and not natural 1)
/// - `PartialSuccess`: `dc - 2 <= total < dc` (and not natural 1)
/// - Failure: natural 1 or `total <= dc - 3`
#[must_use]
pub fn classify_roll_outcome(roll: &RollResult, dc: u8) -> RollOutcome {
    let target = i64::from(dc);
    let nat_d20 = roll.natural_d20();
    if nat_d20 == Some(20) {
        return RollOutcome::CriticalSuccess;
    }
    if nat_d20 == Some(1) {
        return RollOutcome::Failure;
    }
    if roll.total >= target + 5 {
        RollOutcome::CriticalSuccess
    } else if roll.total >= target {
        RollOutcome::FullSuccess
    } else if roll.total >= target - 2 {
        RollOutcome::PartialSuccess
    } else {
        RollOutcome::Failure
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StakesChoice {
    #[default]
    RiskyRoll,
    SafeFallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StakesProposal {
    pub understood_intent: String,
    pub check_label: Option<String>,
    pub formula: Option<DiceExpression>,
    pub difficulty_label: Option<String>,
    pub dc: Option<u8>,
    pub failure_cost: String,
    pub safe_fallback: String,
    pub message_id: Option<i64>,
    #[serde(default)]
    pub leverage_label: Option<String>,
    #[serde(default)]
    pub formula_breakdown: Option<String>,
    #[serde(default)]
    pub chosen_branch: StakesChoice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TieBreaker {
    CaptainThenRandom,
    Random,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayerSlotState {
    Pending,
    ActionRecorded {
        text: String,
        source_message_id: i64,
        stakes: Option<Box<StakesProposal>>,
        confirmed: bool,
        locked_roll: Option<RollResult>,
        ready: bool,
    },
    Paused {
        missed_streak: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoteOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoteWindowState {
    pub prompt: String,
    pub options: Vec<VoteOption>,
    pub votes: BTreeMap<UserId, String>,
    pub tie_breaker: TieBreaker,
    pub extended_once: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionWindow {
    pub id: WindowId,
    pub campaign_id: CampaignId,
    pub scene_id: String,
    pub kind: WindowKind,
    pub status: WindowStatus,
    pub opens_at_ms: u64,
    pub deadline_ms: u64,
    pub version: i64,
    pub scoreboard_message_id: Option<i64>,
    pub slots: BTreeMap<UserId, PlayerSlotState>,
    pub vote: Option<VoteWindowState>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WindowError {
    #[error("window is not open")]
    WindowNotOpen,
    #[error("operation not allowed for this window kind")]
    WrongWindowKind,
    #[error("slot for user {0} not found")]
    SlotMissing(UserId),
    #[error("player is paused")]
    PlayerPaused,
    #[error("no recorded action for this player")]
    NoActionRecorded,
    #[error("roll already locked for this action")]
    RollAlreadyLocked,
    #[error("window has no vote state")]
    NoVoteWindow,
    #[error("unknown vote option {0:?}")]
    UnknownVoteOption(String),
}

impl ActionWindow {
    #[must_use]
    pub fn active_players(&self) -> Vec<UserId> {
        self.slots
            .iter()
            .filter(|(_, state)| !matches!(state, PlayerSlotState::Paused { .. }))
            .map(|(user, _)| *user)
            .collect()
    }

    #[must_use]
    pub fn all_active_ready(&self) -> bool {
        let active = self.active_players();
        !active.is_empty()
            && active.iter().all(|user| {
                matches!(
                    self.slots.get(user),
                    Some(PlayerSlotState::ActionRecorded { ready: true, .. })
                )
            })
    }

    #[must_use]
    pub fn all_active_voted(&self) -> bool {
        let Some(vote) = &self.vote else {
            return false;
        };
        let active = self.active_players();
        !active.is_empty() && active.iter().all(|user| vote.votes.contains_key(user))
    }

    #[must_use]
    pub fn can_close_early(&self) -> bool {
        self.status == WindowStatus::Open
            && match self.kind {
                WindowKind::Action => self.all_active_ready(),
                WindowKind::Vote => self.all_active_voted(),
            }
    }

    pub fn record_action(
        &mut self,
        user: UserId,
        text: String,
        source_message_id: i64,
        stakes: Option<StakesProposal>,
    ) -> Result<(), WindowError> {
        if self.status != WindowStatus::Open {
            return Err(WindowError::WindowNotOpen);
        }
        if self.kind != WindowKind::Action {
            return Err(WindowError::WrongWindowKind);
        }
        match self.slots.get(&user) {
            Some(PlayerSlotState::Paused { .. }) => return Err(WindowError::PlayerPaused),
            Some(PlayerSlotState::ActionRecorded {
                locked_roll: Some(_),
                ..
            }) => return Err(WindowError::RollAlreadyLocked),
            _ => {}
        }
        self.slots.insert(
            user,
            PlayerSlotState::ActionRecorded {
                text,
                source_message_id,
                stakes: stakes.map(Box::new),
                confirmed: false,
                locked_roll: None,
                ready: false,
            },
        );
        Ok(())
    }

    pub fn choose_safe_fallback(&mut self, user: UserId) -> Result<String, WindowError> {
        if self.status != WindowStatus::Open {
            return Err(WindowError::WindowNotOpen);
        }
        if self.kind != WindowKind::Action {
            return Err(WindowError::WrongWindowKind);
        }
        match self.slots.get_mut(&user) {
            Some(PlayerSlotState::ActionRecorded {
                stakes,
                confirmed,
                locked_roll,
                ready,
                ..
            }) => {
                if locked_roll.is_some() || *ready {
                    return Err(WindowError::RollAlreadyLocked);
                }
                let fallback_text = stakes
                    .as_deref()
                    .map(|s| s.safe_fallback.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .ok_or(WindowError::NoActionRecorded)?;
                if let Some(st) = stakes.as_deref_mut() {
                    st.dc = None;
                    st.formula = None;
                    st.chosen_branch = StakesChoice::SafeFallback;
                }
                *confirmed = true;
                *locked_roll = None;
                *ready = true;
                Ok(fallback_text)
            }
            Some(PlayerSlotState::Paused { .. }) => Err(WindowError::PlayerPaused),
            Some(PlayerSlotState::Pending) => Err(WindowError::NoActionRecorded),
            None => Err(WindowError::SlotMissing(user)),
        }
    }

    pub fn confirm_and_lock_roll(
        &mut self,
        user: UserId,
        roll: RollResult,
    ) -> Result<(), WindowError> {
        if self.status != WindowStatus::Open {
            return Err(WindowError::WindowNotOpen);
        }
        if self.kind != WindowKind::Action {
            return Err(WindowError::WrongWindowKind);
        }
        match self.slots.get_mut(&user) {
            Some(PlayerSlotState::ActionRecorded {
                confirmed,
                locked_roll,
                ready,
                ..
            }) => {
                if locked_roll.is_some() || *ready {
                    return Err(WindowError::RollAlreadyLocked);
                }
                *confirmed = true;
                *locked_roll = Some(roll);
                *ready = true;
                Ok(())
            }
            Some(_) => Err(WindowError::NoActionRecorded),
            None => Err(WindowError::SlotMissing(user)),
        }
    }

    pub fn mark_ready(&mut self, user: UserId) -> Result<(), WindowError> {
        if self.status != WindowStatus::Open {
            return Err(WindowError::WindowNotOpen);
        }
        if self.kind != WindowKind::Action {
            return Err(WindowError::WrongWindowKind);
        }
        match self.slots.get_mut(&user) {
            Some(PlayerSlotState::ActionRecorded { ready, .. }) => {
                *ready = true;
                Ok(())
            }
            Some(_) => Err(WindowError::NoActionRecorded),
            None => Err(WindowError::SlotMissing(user)),
        }
    }

    pub fn pause_player(&mut self, user: UserId, missed_streak: u8) -> Result<(), WindowError> {
        if matches!(
            self.slots.get(&user),
            Some(PlayerSlotState::ActionRecorded {
                locked_roll: Some(_),
                ..
            })
        ) {
            return Err(WindowError::RollAlreadyLocked);
        }
        self.slots
            .insert(user, PlayerSlotState::Paused { missed_streak });
        if let Some(vote) = self.vote.as_mut() {
            vote.votes.remove(&user);
        }
        Ok(())
    }

    pub fn cast_vote(&mut self, user: UserId, option_id: &str) -> Result<(), WindowError> {
        if self.status != WindowStatus::Open {
            return Err(WindowError::WindowNotOpen);
        }
        if self.kind != WindowKind::Vote {
            return Err(WindowError::WrongWindowKind);
        }
        if matches!(self.slots.get(&user), Some(PlayerSlotState::Paused { .. })) {
            return Err(WindowError::PlayerPaused);
        }
        let Some(vote) = self.vote.as_mut() else {
            return Err(WindowError::NoVoteWindow);
        };
        if !vote.options.iter().any(|option| option.id == option_id) {
            return Err(WindowError::UnknownVoteOption(option_id.to_string()));
        }
        vote.votes.insert(user, option_id.to_string());
        Ok(())
    }

    /// Resolve a vote window among active voters. Silence never counts as a vote.
    /// Returns `None` if nobody voted.
    #[must_use]
    pub fn resolve_vote(&self, captain: UserId) -> Option<String> {
        let vote = self.vote.as_ref()?;
        let active: std::collections::BTreeSet<UserId> =
            self.active_players().into_iter().collect();
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for (voter, choice) in &vote.votes {
            if active.contains(voter) {
                *counts.entry(choice.as_str()).or_insert(0) += 1;
            }
        }
        let max_votes = counts.values().copied().max()?;
        let tied: Vec<&str> = counts
            .into_iter()
            .filter_map(|(opt, count)| (count == max_votes).then_some(opt))
            .collect();
        if tied.len() == 1 {
            return Some(tied[0].to_string());
        }
        if vote.tie_breaker == TieBreaker::CaptainThenRandom
            && let Some(captain_choice) = vote.votes.get(&captain)
            && tied.contains(&captain_choice.as_str())
        {
            return Some(captain_choice.clone());
        }
        let idx = rand::RngExt::random_range(&mut rand::rng(), 0..tied.len());
        Some(tied[idx].to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vote_state() -> VoteWindowState {
        VoteWindowState {
            prompt: "Куда идем?".into(),
            options: vec![
                VoteOption {
                    id: "crypt".into(),
                    label: "Склеп".into(),
                },
                VoteOption {
                    id: "tavern".into(),
                    label: "Таверна".into(),
                },
            ],
            votes: BTreeMap::new(),
            tie_breaker: TieBreaker::CaptainThenRandom,
            extended_once: false,
        }
    }

    fn window_with(kind: WindowKind, players: &[i64]) -> ActionWindow {
        let vote = (kind == WindowKind::Vote).then(vote_state);
        ActionWindow {
            id: WindowId("win-1".into()),
            campaign_id: CampaignId("camp-1".into()),
            scene_id: "scene-1".into(),
            kind,
            status: WindowStatus::Open,
            opens_at_ms: 0,
            deadline_ms: 900_000,
            version: 1,
            scoreboard_message_id: None,
            slots: players
                .iter()
                .map(|id| (UserId(*id), PlayerSlotState::Pending))
                .collect(),
            vote,
        }
    }

    fn locked_roll(total: i64) -> RollResult {
        RollResult {
            terms: Vec::new(),
            total,
        }
    }

    #[test]
    fn action_window_closes_early_when_everyone_is_ready() {
        let mut window = window_with(WindowKind::Action, &[1, 2]);
        assert!(!window.can_close_early());

        for user in [UserId(1), UserId(2)] {
            window
                .record_action(user, "осматриваю зал".into(), 10, None)
                .unwrap();
            window.confirm_and_lock_roll(user, locked_roll(14)).unwrap();
        }
        assert!(window.can_close_early());
        assert!(matches!(
            window.record_action(UserId(1), "передумал".into(), 11, None),
            Err(WindowError::RollAlreadyLocked)
        ));
    }

    #[test]
    fn paused_players_are_excluded_and_silence_is_not_a_vote() {
        let mut window = window_with(WindowKind::Vote, &[1, 2, 3]);
        window.cast_vote(UserId(1), "crypt").unwrap();
        window.cast_vote(UserId(2), "tavern").unwrap();
        assert!(!window.can_close_early());

        window.pause_player(UserId(3), 2).unwrap();
        assert!(window.can_close_early());
        assert_eq!(window.resolve_vote(UserId(1)), Some("crypt".to_string()));
        assert!(matches!(
            window.cast_vote(UserId(3), "crypt"),
            Err(WindowError::PlayerPaused)
        ));
    }
}
