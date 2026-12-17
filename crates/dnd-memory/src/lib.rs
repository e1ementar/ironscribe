//! Multi-tier world memory (structured state, rolling summaries, and lore retrieval).

pub mod context {
    use dnd_domain::Campaign;

    #[derive(Debug, Clone)]
    pub struct ContextWindow {
        pub state_summary: String,
        pub recent_summaries: Vec<String>,
        pub retrieved_lore: Vec<String>,
    }

    #[must_use]
    pub fn build_minimal_state_summary(campaign: &Campaign) -> String {
        format!(
            "Campaign: {} | Ruleset: {:?} | Combat: {:?} | Turn: {}",
            campaign.name,
            campaign.settings.ruleset,
            campaign.settings.combat_mode,
            campaign.turn.0
        )
    }
}
