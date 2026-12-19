//! Epistemic memory: observed facts, hypotheses, and open questions grouped
//! into checkable episode summaries.

use serde::{Deserialize, Serialize};

use crate::model::{CampaignId, TurnNumber};
use crate::window::WindowId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicStatus {
    ObservedFact,
    Hypothesis,
    OpenQuestion,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    #[default]
    Fact,
    Npc,
    Intel,
    Promise,
    Lead,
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
    #[serde(default)]
    pub kind: EntryKind,
    #[serde(default)]
    pub hook_id: Option<String>,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub resolution: Option<String>,
    #[serde(default)]
    pub pinned: bool,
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
            kind: EntryKind::Fact,
            hook_id: None,
            resolved: false,
            resolution: None,
            pinned: false,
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
