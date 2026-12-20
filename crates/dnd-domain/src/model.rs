//! Pure domain models: campaigns, characters, abilities, skills, conditions, and pending rolls.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UserId(pub i64);

impl std::fmt::Display for UserId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CampaignId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CharacterId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RollId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TurnNumber(pub u32);

impl TurnNumber {
    #[must_use]
    pub const fn increment(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RulesetKind {
    Srd2014,
    Srd2024,
    RulesLite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CombatMode {
    TheaterOfTheMind,
    TacticalGrid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnTriggerMode {
    Explicit,
    Debounce,
    ForumTopics,
    SmartRouter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    En,
    Ru,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CampaignRole {
    Owner,
    CoDm,
    Player,
    Observer,
}

impl CampaignRole {
    #[must_use]
    pub const fn is_dm(self) -> bool {
        matches!(self, Self::Owner | Self::CoDm)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CampaignMode {
    #[default]
    Oneshot,
    Evening,
    Saga,
}

impl CampaignMode {
    #[must_use]
    pub const fn total_acts(self) -> u8 {
        match self {
            Self::Oneshot => 1,
            Self::Evening => 2,
            Self::Saga => 3,
        }
    }

    #[must_use]
    pub const fn default_max_windows(self) -> u16 {
        match self {
            Self::Oneshot => 12,
            Self::Evening => 24,
            Self::Saga => 36,
        }
    }

    #[must_use]
    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Oneshot => "Вылазка (1 акт)",
            Self::Evening => "Вечер (2 акта)",
            Self::Saga => "Сага (3 акта)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartySecret {
    pub id: String,
    pub campaign_id: CampaignId,
    pub recipient_user_id: UserId,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub revealed_to_party: bool,
    #[serde(default)]
    pub created_at_ms: u64,
}

const fn default_current_act() -> u8 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignProjection {
    #[serde(default)]
    pub current_scene_id: String,
    #[serde(default = "default_current_act")]
    pub current_act: u8,
    #[serde(default)]
    pub front_clock_current: u8,
    #[serde(default)]
    pub short_rests_taken: u8,
    #[serde(default)]
    pub long_rests_taken: u8,
    #[serde(default)]
    pub active_enemies: Vec<crate::scenario::CombatEnemy>,
    #[serde(default)]
    pub active_track: Option<crate::scenario::SceneTrack>,
    #[serde(default)]
    pub factions: Vec<crate::scenario::FactionStanding>,
    #[serde(default)]
    pub aided_users: BTreeMap<UserId, UserId>,
    #[serde(default)]
    pub pending_level_ups: Vec<UserId>,
    #[serde(default)]
    pub recent_narrations: Vec<String>,
    #[serde(default)]
    pub complications_pending: u8,
}

impl Default for CampaignProjection {
    fn default() -> Self {
        Self {
            current_scene_id: String::new(),
            current_act: default_current_act(),
            front_clock_current: 0,
            short_rests_taken: 0,
            long_rests_taken: 0,
            active_enemies: Vec::new(),
            active_track: None,
            factions: Vec::new(),
            aided_users: BTreeMap::new(),
            pending_level_ups: Vec::new(),
            recent_narrations: Vec::new(),
            complications_pending: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignSettings {
    pub ruleset: RulesetKind,
    pub combat_mode: CombatMode,
    pub turn_trigger: TurnTriggerMode,
    pub locale: Locale,
    #[serde(default)]
    pub show_en_terms_hint: bool,
    #[serde(default)]
    pub window_preset: crate::window::WindowPreset,
    #[serde(default)]
    pub campaign_mode: CampaignMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Campaign {
    pub id: CampaignId,
    pub telegram_chat_id: i64,
    #[serde(default)]
    pub telegram_thread_id: Option<i32>,
    pub name: String,
    pub settings: CampaignSettings,
    pub owner: UserId,
    pub members: BTreeMap<UserId, CampaignRole>,
    pub turn: TurnNumber,
    pub version: i64,
    pub initiative_order: Vec<CharacterId>,
    pub active_character: Option<CharacterId>,
}

impl Campaign {
    #[must_use]
    pub fn role_of(&self, user: UserId) -> Option<CampaignRole> {
        self.members.get(&user).copied()
    }

    pub fn next_turn(&mut self) -> TurnNumber {
        self.turn = self.turn.increment();
        self.turn
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ability {
    Str,
    Dex,
    Con,
    Int,
    Wis,
    Cha,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbilityScores {
    pub strength: u8,
    pub dexterity: u8,
    pub constitution: u8,
    pub intelligence: u8,
    pub wisdom: u8,
    pub charisma: u8,
}

impl AbilityScores {
    #[must_use]
    pub const fn new(
        strength: u8,
        dexterity: u8,
        constitution: u8,
        intelligence: u8,
        wisdom: u8,
        charisma: u8,
    ) -> Self {
        Self {
            strength,
            dexterity,
            constitution,
            intelligence,
            wisdom,
            charisma,
        }
    }

    #[must_use]
    pub const fn ability(&self, ability: Ability) -> u8 {
        match ability {
            Ability::Str => self.strength,
            Ability::Dex => self.dexterity,
            Ability::Con => self.constitution,
            Ability::Int => self.intelligence,
            Ability::Wis => self.wisdom,
            Ability::Cha => self.charisma,
        }
    }

    /// 5e modifier: floor((score - 10) / 2).
    #[must_use]
    pub fn modifier(&self, ability: Ability) -> i8 {
        let score = i32::from(self.ability(ability));
        i8::try_from((score - 10).div_euclid(2)).unwrap_or(0)
    }
}

impl Default for AbilityScores {
    fn default() -> Self {
        Self::new(10, 10, 10, 10, 10, 10)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Skill {
    Acrobatics,
    AnimalHandling,
    Arcana,
    Athletics,
    Deception,
    History,
    Insight,
    Intimidation,
    Investigation,
    Medicine,
    Nature,
    Perception,
    Performance,
    Persuasion,
    Religion,
    SleightOfHand,
    Stealth,
    Survival,
}

impl Skill {
    pub const ALL: [Skill; 18] = [
        Skill::Acrobatics,
        Skill::AnimalHandling,
        Skill::Arcana,
        Skill::Athletics,
        Skill::Deception,
        Skill::History,
        Skill::Insight,
        Skill::Intimidation,
        Skill::Investigation,
        Skill::Medicine,
        Skill::Nature,
        Skill::Perception,
        Skill::Performance,
        Skill::Persuasion,
        Skill::Religion,
        Skill::SleightOfHand,
        Skill::Stealth,
        Skill::Survival,
    ];

    #[must_use]
    pub const fn ability(self) -> Ability {
        match self {
            Self::Acrobatics | Self::SleightOfHand | Self::Stealth => Ability::Dex,
            Self::AnimalHandling
            | Self::Insight
            | Self::Medicine
            | Self::Perception
            | Self::Survival => Ability::Wis,
            Self::Arcana | Self::History | Self::Investigation | Self::Nature | Self::Religion => {
                Ability::Int
            }
            Self::Athletics => Ability::Str,
            Self::Deception | Self::Intimidation | Self::Performance | Self::Persuasion => {
                Ability::Cha
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    Blinded,
    Charmed,
    Deafened,
    Exhaustion,
    Frightened,
    Grappled,
    Incapacitated,
    Invisible,
    Paralyzed,
    Petrified,
    Poisoned,
    Prone,
    Restrained,
    Stunned,
    Unconscious,
}

impl Condition {
    pub const ALL: [Condition; 15] = [
        Condition::Blinded,
        Condition::Charmed,
        Condition::Deafened,
        Condition::Exhaustion,
        Condition::Frightened,
        Condition::Grappled,
        Condition::Incapacitated,
        Condition::Invisible,
        Condition::Paralyzed,
        Condition::Petrified,
        Condition::Poisoned,
        Condition::Prone,
        Condition::Restrained,
        Condition::Stunned,
        Condition::Unconscious,
    ];
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    #[default]
    Active,
    Used,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub name: String,
    pub quantity: u16,
    pub notes: Option<String>,
    #[serde(default)]
    pub is_key: bool,
    #[serde(default)]
    pub hook_id: Option<String>,
    #[serde(default)]
    pub status: ItemStatus,
}

impl Item {
    #[must_use]
    pub fn new(name: impl Into<String>, quantity: u16, notes: Option<String>) -> Self {
        Self {
            name: name.into(),
            quantity,
            notes,
            is_key: false,
            hook_id: None,
            status: ItemStatus::Active,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpellSlotTier {
    pub level: u8,
    pub total: u8,
    pub used: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterSheet {
    pub id: CharacterId,
    pub campaign_id: CampaignId,
    pub owner: UserId,
    pub name: String,
    #[serde(default)]
    pub archetype: Option<String>,
    pub hp_current: i32,
    pub hp_max: u16,
    pub temp_hp: u16,
    pub ac: u8,
    pub level: u8,
    pub xp: u32,
    pub proficiency_bonus: u8,
    pub abilities: AbilityScores,
    pub skill_proficiencies: Vec<Skill>,
    pub saving_throw_proficiencies: Vec<Ability>,
    pub spell_slots: Vec<SpellSlotTier>,
    pub inventory: Vec<Item>,
    pub conditions: Vec<Condition>,
    #[serde(default)]
    pub exhaustion_level: u8,
    pub auto_roll: bool,
    #[serde(default)]
    pub inspiration: bool,
    #[serde(default)]
    pub perks: Vec<String>,
    #[serde(default)]
    pub class_ability_uses: BTreeMap<String, u8>,
}

impl CharacterSheet {
    #[must_use]
    pub fn new(
        id: CharacterId,
        campaign_id: CampaignId,
        owner: UserId,
        name: impl Into<String>,
        hp_max: u16,
        ac: u8,
    ) -> Self {
        Self {
            id,
            campaign_id,
            owner,
            name: name.into(),
            archetype: None,
            hp_current: i32::from(hp_max),
            hp_max,
            temp_hp: 0,
            ac,
            level: 1,
            xp: 0,
            proficiency_bonus: 2,
            abilities: AbilityScores::default(),
            skill_proficiencies: Vec::new(),
            saving_throw_proficiencies: Vec::new(),
            spell_slots: Vec::new(),
            inventory: Vec::new(),
            conditions: Vec::new(),
            exhaustion_level: 0,
            auto_roll: false,
            inspiration: false,
            perks: Vec::new(),
            class_ability_uses: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn has_proficiency(&self, skill: Skill) -> bool {
        self.skill_proficiencies.contains(&skill)
    }

    #[must_use]
    pub fn has_save_proficiency(&self, ability: Ability) -> bool {
        self.saving_throw_proficiencies.contains(&ability)
    }

    /// Effective exhaustion level (`0..=6`), reconciling the dedicated counter
    /// with legacy `Condition::Exhaustion` entries.
    #[must_use]
    pub fn effective_exhaustion(&self) -> u8 {
        let from_cond = u8::try_from(
            self.conditions
                .iter()
                .filter(|c| **c == Condition::Exhaustion)
                .count(),
        )
        .unwrap_or(6);
        self.exhaustion_level.max(from_cond).min(6)
    }

    /// True if the hero is down (`hp_current <= 0`) or carries `Condition::Unconscious`.
    #[must_use]
    pub fn is_unconscious(&self) -> bool {
        self.hp_current <= 0 || self.conditions.contains(&Condition::Unconscious)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Advantage {
    Normal,
    Advantage,
    Disadvantage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RollPurpose {
    Attack,
    AbilityCheck,
    SavingThrow,
    SkillCheck,
    Damage,
    Initiative,
    DeathSave,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRoll {
    pub id: RollId,
    pub campaign_id: CampaignId,
    pub character_id: CharacterId,
    pub purpose: RollPurpose,
    pub dc: Option<u8>,
    pub ability: Option<Ability>,
    pub skill: Option<Skill>,
    pub advantage: Advantage,
    pub expression: String,
    pub secret: bool,
    pub message_id: Option<i64>,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

impl PendingRoll {
    #[must_use]
    pub const fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ability_modifiers_follow_5e_table() {
        let scores = AbilityScores::new(8, 10, 12, 15, 16, 17);
        assert_eq!(scores.modifier(Ability::Str), -1);
        assert_eq!(scores.modifier(Ability::Dex), 0);
        assert_eq!(scores.modifier(Ability::Con), 1);
        assert_eq!(scores.modifier(Ability::Int), 2);
        assert_eq!(scores.modifier(Ability::Wis), 3);
        assert_eq!(scores.modifier(Ability::Cha), 3);

        let extremes = AbilityScores::new(1, 7, 9, 10, 29, 30);
        assert_eq!(extremes.modifier(Ability::Str), -5);
        assert_eq!(extremes.modifier(Ability::Dex), -2);
        assert_eq!(extremes.modifier(Ability::Con), -1);
        assert_eq!(extremes.modifier(Ability::Int), 0);
        assert_eq!(extremes.modifier(Ability::Wis), 9);
        assert_eq!(extremes.modifier(Ability::Cha), 10);
    }

    #[test]
    fn every_skill_maps_to_an_ability() {
        assert_eq!(Skill::ALL.len(), 18);
        assert_eq!(Skill::Athletics.ability(), Ability::Str);
        assert_eq!(Skill::Stealth.ability(), Ability::Dex);
        assert_eq!(Skill::Arcana.ability(), Ability::Int);
        assert_eq!(Skill::Perception.ability(), Ability::Wis);
        assert_eq!(Skill::Persuasion.ability(), Ability::Cha);
    }
}
