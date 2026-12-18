//! Epistemic memory: observed facts, hypotheses, and open questions grouped
//! into checkable episode summaries.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{CampaignId, TurnNumber};
use crate::scenario::FinaleOutcome;
use crate::window::WindowId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicStatus {
    ObservedFact,
    Hypothesis,
    OpenQuestion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpistemicEntry {
    pub id: String,
    pub campaign_id: CampaignId,
    pub status: EpistemicStatus,
    pub text: String,
    pub source_message_id: Option<i64>,
    pub turn: TurnNumber,
    pub contested: bool,
}

impl EpistemicEntry {
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        campaign_id: CampaignId,
        status: EpistemicStatus,
        text: impl Into<String>,
        turn: TurnNumber,
    ) -> Self {
        Self {
            id: id.into(),
            campaign_id,
            status,
            text: text.into(),
            source_message_id: None,
            turn,
            contested: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodeSummary {
    pub id: String,
    pub campaign_id: CampaignId,
    pub episode_number: u32,
    pub entries: Vec<EpistemicEntry>,
    pub editable_until_window_id: Option<WindowId>,
    pub approved: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub finale_milestones: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finale_outcome: Option<FinaleOutcome>,
}

impl EpisodeSummary {
    #[must_use]
    pub fn new(id: impl Into<String>, campaign_id: CampaignId, episode_number: u32) -> Self {
        Self {
            id: id.into(),
            campaign_id,
            episode_number,
            entries: Vec::new(),
            editable_until_window_id: None,
            approved: false,
            finale_milestones: BTreeMap::new(),
            finale_outcome: None,
        }
    }

    pub fn contested_entries(&self) -> impl Iterator<Item = &EpistemicEntry> {
        self.entries.iter().filter(|entry| entry.contested)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_saved_before_finale_progress_still_load() {
        let saved = serde_json::json!({
            "id": "episode",
            "campaign_id": "campaign",
            "episode_number": 1,
            "entries": [],
            "editable_until_window_id": null,
            "approved": false
        });
        let summary: EpisodeSummary = serde_json::from_value(saved).unwrap();
        assert!(summary.finale_milestones.is_empty());
        assert!(summary.finale_outcome.is_none());
    }

    #[test]
    fn constructors_set_safe_defaults() {
        let campaign = CampaignId("camp-1".into());
        let entry = EpistemicEntry::new(
            "e-1",
            campaign.clone(),
            EpistemicStatus::Hypothesis,
            "Культ следит за фонтаном",
            TurnNumber(2),
        );
        assert!(!entry.contested);
        let mut summary = EpisodeSummary::new("ep-1", campaign, 3);
        summary.entries.push(entry);
        assert_eq!(summary.contested_entries().count(), 0);
    }
}
