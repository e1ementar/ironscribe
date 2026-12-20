//! Append-only domain event log and turn snapshots for `/undo`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::dice::RollResult;
use crate::model::{
    CampaignId, CharacterId, CharacterSheet, Condition, Item, RollId, RollPurpose, TurnNumber,
    UserId,
};
use crate::scenario::SceneTrackKind;
use crate::window::RollOutcome;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GameEvent {
    TurnStarted {
        campaign_id: CampaignId,
        turn: TurnNumber,
        actor: CharacterId,
    },
    RollRequested {
        campaign_id: CampaignId,
        roll: RollId,
        character: CharacterId,
        purpose: RollPurpose,
        dc: Option<u8>,
        secret: bool,
    },
    RollResolved {
        campaign_id: CampaignId,
        roll: RollId,
        character: CharacterId,
        total: i64,
        success: Option<bool>,
        breakdown: RollResult,
        #[serde(default)]
        outcome: Option<RollOutcome>,
    },
    HpChanged {
        campaign_id: CampaignId,
        character: CharacterId,
        delta: i32,
        temp_hp_delta: i32,
        new_current: i32,
    },
    ItemGranted {
        campaign_id: CampaignId,
        character: CharacterId,
        item: Item,
    },
    ItemRemoved {
        campaign_id: CampaignId,
        character: CharacterId,
        item: Item,
    },
    ConditionApplied {
        campaign_id: CampaignId,
        character: CharacterId,
        condition: Condition,
        duration_rounds: Option<u8>,
    },
    ConditionRemoved {
        campaign_id: CampaignId,
        character: CharacterId,
        condition: Condition,
    },
    SpellSlotSpent {
        campaign_id: CampaignId,
        character: CharacterId,
        slot_level: u8,
        remaining: u8,
    },
    SceneChanged {
        campaign_id: CampaignId,
        scene: String,
    },
    DmWhisperSent {
        campaign_id: CampaignId,
        recipient: UserId,
        text: String,
    },
    ManualOverride {
        campaign_id: CampaignId,
        actor: UserId,
        description: String,
        before: String,
        after: String,
    },
    ClockAdvanced {
        campaign_id: CampaignId,
        clock_name: String,
        new_value: u8,
        max_value: u8,
        reason: String,
    },
    DmNarrated {
        campaign_id: CampaignId,
        turn: TurnNumber,
        scene_id: String,
        text: String,
    },
    ItemUsed {
        campaign_id: CampaignId,
        character: CharacterId,
        item_name: String,
        #[serde(default)]
        hook_id: Option<String>,
        outcome: String,
    },
    LeadPlanted {
        campaign_id: CampaignId,
        lead_id: String,
        kind: String,
        #[serde(default)]
        hook_id: Option<String>,
        text: String,
        scene_id: String,
    },
    LeadResolved {
        campaign_id: CampaignId,
        lead_id: String,
        #[serde(default)]
        hook_id: Option<String>,
        outcome: String,
    },
    CampaignFinished {
        campaign_id: CampaignId,
        outcome: String,
        summary: String,
    },
    EnemyDamaged {
        campaign_id: CampaignId,
        enemy_id: String,
        enemy_name: String,
        damage: i32,
        remaining_hp: i32,
        defeated: bool,
    },
    EnemyAttacked {
        campaign_id: CampaignId,
        enemy_id: String,
        enemy_name: String,
        target_user_id: UserId,
        hit: bool,
        critical: bool,
        total: i32,
        target_ac: u8,
        damage: i32,
    },
    BossPhaseChanged {
        campaign_id: CampaignId,
        enemy_id: String,
        enemy_name: String,
        phase: u8,
        telegraphed_attack: Option<String>,
    },
    ClassAbilityUsed {
        campaign_id: CampaignId,
        user_id: UserId,
        ability_id: String,
        ability_name: String,
        effect: String,
    },
    PartyRested {
        campaign_id: CampaignId,
        long_rest: bool,
        clock_ticked: bool,
    },
    CharacterLeveledUp {
        campaign_id: CampaignId,
        user_id: UserId,
        new_level: u8,
        perk_id: String,
    },
    FactionChanged {
        campaign_id: CampaignId,
        faction_id: String,
        new_score: i8,
        reason: String,
    },
    SceneTrackUpdated {
        campaign_id: CampaignId,
        kind: SceneTrackKind,
        label: String,
        current: u8,
        max: u8,
    },
    InspirationChanged {
        campaign_id: CampaignId,
        user_id: UserId,
        has_inspiration: bool,
        reason: String,
    },
    SecretDelivered {
        campaign_id: CampaignId,
        secret_id: String,
        recipient_user_id: UserId,
        title: String,
    },
}

impl GameEvent {
    #[must_use]
    pub fn campaign_id(&self) -> &CampaignId {
        match self {
            Self::TurnStarted { campaign_id, .. }
            | Self::RollRequested { campaign_id, .. }
            | Self::RollResolved { campaign_id, .. }
            | Self::HpChanged { campaign_id, .. }
            | Self::ItemGranted { campaign_id, .. }
            | Self::ItemRemoved { campaign_id, .. }
            | Self::ConditionApplied { campaign_id, .. }
            | Self::ConditionRemoved { campaign_id, .. }
            | Self::SpellSlotSpent { campaign_id, .. }
            | Self::SceneChanged { campaign_id, .. }
            | Self::DmWhisperSent { campaign_id, .. }
            | Self::ManualOverride { campaign_id, .. }
            | Self::ClockAdvanced { campaign_id, .. }
            | Self::DmNarrated { campaign_id, .. }
            | Self::ItemUsed { campaign_id, .. }
            | Self::LeadPlanted { campaign_id, .. }
            | Self::LeadResolved { campaign_id, .. }
            | Self::CampaignFinished { campaign_id, .. }
            | Self::EnemyDamaged { campaign_id, .. }
            | Self::EnemyAttacked { campaign_id, .. }
            | Self::BossPhaseChanged { campaign_id, .. }
            | Self::ClassAbilityUsed { campaign_id, .. }
            | Self::PartyRested { campaign_id, .. }
            | Self::CharacterLeveledUp { campaign_id, .. }
            | Self::FactionChanged { campaign_id, .. }
            | Self::SceneTrackUpdated { campaign_id, .. }
            | Self::InspirationChanged { campaign_id, .. }
            | Self::SecretDelivered { campaign_id, .. } => campaign_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedEvent {
    pub seq: u64,
    pub at_ms: u64,
    pub event: GameEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSnapshot {
    pub campaign_id: CampaignId,
    pub turn: TurnNumber,
    pub taken_at_ms: u64,
    pub characters: BTreeMap<CharacterId, CharacterSheet>,
}
