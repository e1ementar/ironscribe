// crates/dnd-rules/src/combat.rs
//! Combat rules: concentration checks, reactions, and opportunity attacks.
//!
//! Built on [`dnd_domain::model`] and the [`Srd2024`] rules engine.

use dnd_domain::model::{Ability, Advantage, CharacterId, CharacterSheet};
use serde::{Deserialize, Serialize};

use crate::{Ruleset, Srd2024};

/// Errors produced while tracking a combatant's turn.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
// The `Combat*` names are fixed public API; silence the module-name repetition.
#[allow(clippy::module_name_repetitions)]
pub enum CombatRuleError {
    /// The character already spent its reaction this turn.
    #[error("reaction already used this turn")]
    ReactionAlreadyUsed,
    /// A custom [`ReactionKind::Other`] was given a blank label.
    #[error("custom reaction is missing a label")]
    UnnamedReaction,
}

/// Outcome of a concentration check: the save DC and the roll formula.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConcentrationCheck {
    /// Difficulty class: `max(10, damage / 2)` clamped to [`u8::MAX`].
    pub dc: u8,
    /// Constitution saving throw formula, e.g. `1d20+5`.
    pub formula: String,
}

/// Concentration check triggered by taking `damage_taken` mid-turn.
///
/// The DC is `max(10, damage_taken / 2)` clamped to [`u8::MAX`]; the formula is
/// the character's Constitution saving throw as built by [`Srd2024`].
#[must_use]
pub fn concentration_check(
    sheet: &CharacterSheet,
    damage_taken: u32,
    advantage: Advantage,
) -> ConcentrationCheck {
    let dc = u8::try_from((damage_taken / 2).max(10)).unwrap_or(u8::MAX);
    let modifier = Srd2024.saving_throw_modifier(sheet, Ability::Con);
    let formula = Srd2024.build_d20_formula(modifier, advantage);
    ConcentrationCheck { dc, formula }
}

/// The kinds of reactions a character can spend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReactionKind {
    /// Strike a foe that leaves the character's reach.
    OpportunityAttack,
    /// Cast *Shield* as a reaction.
    ShieldSpell,
    /// Cast *Counterspell* as a reaction.
    Counterspell,
    /// Perform an action that was readied earlier.
    ReadiedAction,
    /// Any other reaction, identified by a free-form label.
    Other(String),
}

/// Per-turn resource tracking for one combatant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
// The `Combatant*` name is fixed public API; silence the module-name repetition.
#[allow(clippy::module_name_repetitions)]
pub struct CombatantTurnState {
    /// Character this turn state tracks.
    pub character_id: CharacterId,
    /// Whether the reaction has been spent this turn.
    pub reaction_used: bool,
    /// Spell the character is concentrating on, if any.
    pub concentrating_on: Option<String>,
    /// Whether the main action has been spent this turn.
    pub action_used: bool,
    /// Whether the bonus action has been spent this turn.
    pub bonus_action_used: bool,
}

impl CombatantTurnState {
    /// A fresh turn state with every resource available.
    #[must_use]
    pub const fn new(character_id: CharacterId) -> Self {
        Self {
            character_id,
            reaction_used: false,
            concentrating_on: None,
            action_used: false,
            bonus_action_used: false,
        }
    }

    /// Refresh action economy at the start of the combatant's turn.
    pub fn start_turn(&mut self) {
        self.reaction_used = false;
        self.action_used = false;
        self.bonus_action_used = false;
    }

    /// Spend the reaction for this turn.
    ///
    /// # Errors
    ///
    /// Returns [`CombatRuleError::ReactionAlreadyUsed`] when the reaction is
    /// already spent, or [`CombatRuleError::UnnamedReaction`] when a
    /// [`ReactionKind::Other`] label is blank.
    pub fn spend_reaction(&mut self, kind: ReactionKind) -> Result<(), CombatRuleError> {
        if self.reaction_used {
            return Err(CombatRuleError::ReactionAlreadyUsed);
        }
        if let ReactionKind::Other(label) = kind
            && label.trim().is_empty()
        {
            return Err(CombatRuleError::UnnamedReaction);
        }
        self.reaction_used = true;
        Ok(())
    }

    /// Whether an opportunity attack can be made right now.
    #[must_use]
    pub const fn can_make_opportunity_attack(
        &self,
        target_disengaged: bool,
        within_reach: bool,
    ) -> bool {
        !self.reaction_used && within_reach && !target_disengaged
    }

    /// Begin concentrating on `spell`.
    pub fn set_concentration(&mut self, spell: impl Into<String>) {
        self.concentrating_on = Some(spell.into());
    }

    /// End the current concentration, if any.
    pub fn drop_concentration(&mut self) {
        self.concentrating_on = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dnd_domain::model::{AbilityScores, CampaignId, UserId};

    fn sheet() -> CharacterSheet {
        let mut s = CharacterSheet::new(
            CharacterId("c1".into()),
            CampaignId("camp1".into()),
            UserId(1),
            "Tester",
            12,
            15,
        );
        s.abilities = AbilityScores::new(10, 14, 16, 10, 10, 10);
        s.saving_throw_proficiencies = vec![Ability::Con];
        s
    }

    #[test]
    fn concentration_dc_is_half_damage_floored_at_ten_and_clamped() {
        let s = sheet();
        assert_eq!(concentration_check(&s, 4, Advantage::Normal).dc, 10);
        assert_eq!(concentration_check(&s, 30, Advantage::Normal).dc, 15);
        assert_eq!(concentration_check(&s, 1000, Advantage::Normal).dc, 255);
    }

    #[test]
    fn concentration_formula_is_the_con_saving_throw() {
        let s = sheet();
        // CON 16 (+3) plus proficiency (+2) at level 1.
        assert_eq!(
            concentration_check(&s, 7, Advantage::Normal).formula,
            "1d20+5"
        );
        assert_eq!(
            concentration_check(&s, 7, Advantage::Advantage).formula,
            "2d20kh1+5"
        );
    }

    #[test]
    fn reaction_is_spent_once_until_the_turn_resets() {
        let mut state = CombatantTurnState::new(CharacterId("c1".into()));
        assert!(
            state
                .spend_reaction(ReactionKind::OpportunityAttack)
                .is_ok()
        );
        assert!(state.reaction_used);
        assert!(state.spend_reaction(ReactionKind::ShieldSpell).is_err());
        state.start_turn();
        assert!(!state.reaction_used);
        assert!(state.spend_reaction(ReactionKind::Counterspell).is_ok());
    }

    #[test]
    fn unnamed_custom_reaction_is_rejected() {
        let mut state = CombatantTurnState::new(CharacterId("c1".into()));
        assert!(
            state
                .spend_reaction(ReactionKind::Other("   ".into()))
                .is_err()
        );
        assert!(!state.reaction_used);
        assert!(
            state
                .spend_reaction(ReactionKind::Other("Feint".into()))
                .is_ok()
        );
    }

    #[test]
    fn opportunity_attack_needs_reach_a_live_reaction_and_no_disengage() {
        let mut state = CombatantTurnState::new(CharacterId("c1".into()));
        assert!(state.can_make_opportunity_attack(false, true));
        assert!(!state.can_make_opportunity_attack(true, true));
        assert!(!state.can_make_opportunity_attack(false, false));
        state
            .spend_reaction(ReactionKind::OpportunityAttack)
            .unwrap();
        assert!(!state.can_make_opportunity_attack(false, true));
    }

    #[test]
    fn concentration_can_be_set_and_dropped() {
        let mut state = CombatantTurnState::new(CharacterId("c1".into()));
        assert_eq!(state.concentrating_on, None);
        state.set_concentration("Hunter's Mark");
        assert_eq!(state.concentrating_on.as_deref(), Some("Hunter's Mark"));
        state.drop_concentration();
        assert_eq!(state.concentrating_on, None);
    }
}
