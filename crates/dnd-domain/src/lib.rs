//! Pure domain types, dice expression parser/roller, window state machine,
//! scenario graphs, epistemic memory, and event sourcing primitives.

pub mod dice;
pub mod event;
pub mod memory;
pub mod model;
pub mod scenario;
pub mod window;

pub use dice::{
    DiceExpression, DiceParseError, DieRoll, RollResult, Selector, SelectorKind, SignedTerm, Term,
    TermRoll,
};
pub use event::{GameEvent, RecordedEvent, TurnSnapshot};
pub use memory::{EpisodeSummary, EpistemicEntry, EpistemicStatus};
pub use model::{
    Ability, AbilityScores, Advantage, Campaign, CampaignId, CampaignRole, CampaignSettings,
    CampaignTone, CharacterId, CharacterSheet, CombatMode, Condition, Item, Locale, PendingRoll,
    RollId, RollPurpose, RulesetKind, Skill, SpellSlotTier, TurnNumber, TurnTriggerMode, UserId,
};
pub use scenario::{
    FrontClock, ScenarioError, ScenarioGraph, SceneEdge, SceneId, SceneNode,
    starter_oneshot_ashen_dawn,
};
pub use window::{
    ActionWindow, PlayerSlotState, StakesProposal, TieBreaker, VoteOption, VoteWindowState,
    WindowError, WindowId, WindowKind, WindowPreset, WindowStatus,
};
