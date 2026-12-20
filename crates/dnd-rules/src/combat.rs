// crates/dnd-rules/src/combat.rs
//! Combat rules: concentration checks, reactions, and opportunity attacks.
//!
//! Built on [`dnd_domain::model`] and the [`Srd2024`] rules engine.

use dnd_domain::dice::DiceExpression;
use dnd_domain::model::{Ability, Advantage, CharacterId, CharacterSheet, SpellSlotTier};
use dnd_domain::scenario::{CombatEnemy, TelegraphedAttack};
use rand::{Rng, RngExt as _};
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

/// Deterministic outcome of an enemy weapon/spell attack against a hero's `AC`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnemyAttackOutcome {
    pub d20_roll: u8,
    pub total: i32,
    pub target_ac: u8,
    pub hit: bool,
    pub critical: bool,
    pub fumble: bool,
    pub damage: i32,
    pub damage_type: String,
}

/// Deterministic outcome of a hero saving throw against a telegraphed boss attack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegraphedSaveOutcome {
    pub d20_roll: u8,
    pub total: i32,
    pub save_dc: u8,
    pub saved: bool,
    pub damage: i32,
}

/// Resolve an enemy attack deterministically against `target.ac`.
///
/// Natural 20 always hits and doubles the weapon damage dice; natural 1 always misses.
#[must_use]
pub fn resolve_enemy_attack<R: Rng + ?Sized>(
    enemy: &CombatEnemy,
    target: &CharacterSheet,
    rng: &mut R,
) -> EnemyAttackOutcome {
    let d20_roll: u8 = rng.random_range(1..=20);
    let critical = d20_roll == 20;
    let fumble = d20_roll == 1;
    let total = i32::from(d20_roll) + i32::from(enemy.to_hit);
    let hit = !fumble && (critical || total >= i32::from(target.ac));
    let damage = if hit {
        let base_expr = DiceExpression::parse(&enemy.damage_formula)
            .or_else(|_| DiceExpression::parse("1d6"))
            .expect("fallback 1d6 is valid");
        let base = base_expr.roll_with_rng(rng).total;
        let rolled = if critical {
            base + base_expr.roll_with_rng(rng).total
        } else {
            base
        };
        i32::try_from(rolled.max(1)).unwrap_or(1)
    } else {
        0
    };
    EnemyAttackOutcome {
        d20_roll,
        total,
        target_ac: target.ac,
        hit,
        critical,
        fumble,
        damage,
        damage_type: enemy.damage_type.clone(),
    }
}

/// Resolve a hero saving throw against a boss's telegraphed heavy attack.
#[must_use]
pub fn resolve_telegraphed_save<R: Rng + ?Sized>(
    atk: &TelegraphedAttack,
    target: &CharacterSheet,
    rng: &mut R,
) -> TelegraphedSaveOutcome {
    let d20_roll: u8 = rng.random_range(1..=20);
    let save_mod = i32::from(Srd2024.saving_throw_modifier(target, atk.save_ability));
    let total = i32::from(d20_roll) + save_mod;
    let saved = d20_roll == 20 || (d20_roll != 1 && total >= i32::from(atk.save_dc));
    let base_expr = DiceExpression::parse(&atk.damage_formula)
        .or_else(|_| DiceExpression::parse("2d6"))
        .expect("fallback 2d6 is valid");
    let raw = i32::try_from(base_expr.roll_with_rng(rng).total.max(1)).unwrap_or(1);
    let has_evasion = target.perks.iter().any(|p| p == "rogue_evasion");
    let damage = if saved {
        if has_evasion { 0 } else { (raw / 2).max(1) }
    } else {
        raw
    };
    TelegraphedSaveOutcome {
        d20_roll,
        total,
        save_dc: atk.save_dc,
        saved,
        damage,
    }
}

/// Recharge cadence for a class signature ability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbilityRecharge {
    ShortRest,
    LongRest,
    SpellSlot,
}

/// Definition of a class signature ability surfaced as an action button in `/hero`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassAbilityDef {
    pub id: &'static str,
    pub archetype: &'static str,
    pub name_ru: &'static str,
    pub summary_ru: &'static str,
    pub max_uses: u8,
    pub recharge: AbilityRecharge,
    pub needs_target: bool,
}

/// Complete catalog of signature abilities across the 4 starter archetypes.
#[must_use]
pub fn class_abilities_for(archetype: &str) -> &'static [ClassAbilityDef] {
    match archetype.trim().to_ascii_lowercase().as_str() {
        "fighter" => &[
            ClassAbilityDef {
                id: "second_wind",
                archetype: "fighter",
                name_ru: "Второе дыхание",
                summary_ru: "Восстановить 1d10 + уровень HP.",
                max_uses: 1,
                recharge: AbilityRecharge::ShortRest,
                needs_target: false,
            },
            ClassAbilityDef {
                id: "action_surge",
                archetype: "fighter",
                name_ru: "Натиск",
                summary_ru: "Получить вдохновение (преимущество на следующий бросок).",
                max_uses: 1,
                recharge: AbilityRecharge::ShortRest,
                needs_target: false,
            },
        ],
        "rogue" => &[
            ClassAbilityDef {
                id: "sneak_strike",
                archetype: "rogue",
                name_ru: "Скрытая атака",
                summary_ru: "Вдохновение и +1d6 к следующему удару из тени.",
                max_uses: 2,
                recharge: AbilityRecharge::ShortRest,
                needs_target: false,
            },
            ClassAbilityDef {
                id: "cunning_evade",
                archetype: "rogue",
                name_ru: "Уход в тень",
                summary_ru: "+4 временных HP за счет уклонения.",
                max_uses: 1,
                recharge: AbilityRecharge::ShortRest,
                needs_target: false,
            },
        ],
        "cleric" => &[
            ClassAbilityDef {
                id: "healing_word",
                archetype: "cleric",
                name_ru: "Целебное слово",
                summary_ru: "Ячейка заклинания: исцелить союзника (1d4 + МДР HP).",
                max_uses: 0,
                recharge: AbilityRecharge::SpellSlot,
                needs_target: true,
            },
            ClassAbilityDef {
                id: "bless_ally",
                archetype: "cleric",
                name_ru: "Благословение",
                summary_ru: "Дать вдохновение себе или союзнику.",
                max_uses: 1,
                recharge: AbilityRecharge::LongRest,
                needs_target: true,
            },
        ],
        "wizard" => &[
            ClassAbilityDef {
                id: "magic_missile",
                archetype: "wizard",
                name_ru: "Магическая стрела",
                summary_ru: "Ячейка заклинания: гарантированный урон 3d4+3 по врагу.",
                max_uses: 0,
                recharge: AbilityRecharge::SpellSlot,
                needs_target: false,
            },
            ClassAbilityDef {
                id: "arcane_shield",
                archetype: "wizard",
                name_ru: "Чародейский щит",
                summary_ru: "Ячейка заклинания: +6 временных HP до следующего удара.",
                max_uses: 0,
                recharge: AbilityRecharge::SpellSlot,
                needs_target: false,
            },
        ],
        _ => &[],
    }
}

/// Find a single [`ClassAbilityDef`] by its stable id.
#[must_use]
pub fn find_class_ability(ability_id: &str) -> Option<&'static ClassAbilityDef> {
    ["fighter", "rogue", "cleric", "wizard"]
        .into_iter()
        .flat_map(class_abilities_for)
        .find(|def| def.id == ability_id)
}

/// A perk card offered when a hero advances from level `1 -> 2` or `2 -> 3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelPerkDef {
    pub id: &'static str,
    pub archetype: &'static str,
    pub target_level: u8,
    pub name_ru: &'static str,
    pub summary_ru: &'static str,
}

/// Two perk card choices for advancing `archetype` to `target_level` (`2` or `3`).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn level_up_perks(archetype: &str, target_level: u8) -> Vec<LevelPerkDef> {
    match (archetype.trim().to_ascii_lowercase().as_str(), target_level) {
        ("fighter", 2) => vec![
            LevelPerkDef {
                id: "fighter_tough",
                archetype: "fighter",
                target_level: 2,
                name_ru: "Стойкость (+4 HP)",
                summary_ru: "Дополнительно +4 к максимальному HP.",
            },
            LevelPerkDef {
                id: "fighter_defense",
                archetype: "fighter",
                target_level: 2,
                name_ru: "Оборона (+1 AC)",
                summary_ru: "Постоянный бонус +1 к классу брони.",
            },
        ],
        ("fighter", _) => vec![
            LevelPerkDef {
                id: "fighter_champion",
                archetype: "fighter",
                target_level: 3,
                name_ru: "Чемпион (+1 заряд натиска)",
                summary_ru: "Дополнительное использование «Натиска» за привал.",
            },
            LevelPerkDef {
                id: "fighter_bulwark",
                archetype: "fighter",
                target_level: 3,
                name_ru: "Бастион (+6 HP)",
                summary_ru: "Дополнительно +6 к максимальному HP.",
            },
        ],
        ("rogue", 2) => vec![
            LevelPerkDef {
                id: "rogue_evasion",
                archetype: "rogue",
                target_level: 2,
                name_ru: "Увертливость",
                summary_ru: "Успешный спасбросок от атак босса снимает весь урон.",
            },
            LevelPerkDef {
                id: "rogue_nimble",
                archetype: "rogue",
                target_level: 2,
                name_ru: "Ловкий силуэт (+1 AC)",
                summary_ru: "Постоянный бонус +1 к классу брони.",
            },
        ],
        ("rogue", _) => vec![
            LevelPerkDef {
                id: "rogue_shadow",
                archetype: "rogue",
                target_level: 3,
                name_ru: "Мастер теней (+1 скрытая атака)",
                summary_ru: "Дополнительный заряд «Скрытой атаки» за привал.",
            },
            LevelPerkDef {
                id: "rogue_grit",
                archetype: "rogue",
                target_level: 3,
                name_ru: "Живучесть (+5 HP)",
                summary_ru: "Дополнительно +5 к максимальному HP.",
            },
        ],
        ("cleric", 2) => vec![
            LevelPerkDef {
                id: "cleric_slot",
                archetype: "cleric",
                target_level: 2,
                name_ru: "Лишняя ячейка (+1 слот)",
                summary_ru: "Дополнительная ячейка заклинаний 1 круга.",
            },
            LevelPerkDef {
                id: "cleric_ward",
                archetype: "cleric",
                target_level: 2,
                name_ru: "Оплот веры (+1 AC)",
                summary_ru: "Постоянный бонус +1 к классу брони.",
            },
        ],
        ("cleric", _) => vec![
            LevelPerkDef {
                id: "cleric_radiance",
                archetype: "cleric",
                target_level: 3,
                name_ru: "Сияющий обет (+1 благословение)",
                summary_ru: "Дополнительный заряд «Благословения».",
            },
            LevelPerkDef {
                id: "cleric_vigor",
                archetype: "cleric",
                target_level: 3,
                name_ru: "Благодать (+5 HP)",
                summary_ru: "Дополнительно +5 к максимальному HP.",
            },
        ],
        ("wizard", 2) => vec![
            LevelPerkDef {
                id: "wizard_slot",
                archetype: "wizard",
                target_level: 2,
                name_ru: "Резерв магии (+1 слот)",
                summary_ru: "Дополнительная ячейка заклинаний 1 круга.",
            },
            LevelPerkDef {
                id: "wizard_ward",
                archetype: "wizard",
                target_level: 2,
                name_ru: "Магический барьер (+4 HP)",
                summary_ru: "Дополнительно +4 к максимальному HP.",
            },
        ],
        _ => vec![
            LevelPerkDef {
                id: "wizard_archmage",
                archetype: "wizard",
                target_level: 3,
                name_ru: "Глубина архива (+1 слот)",
                summary_ru: "Дополнительная ячейка заклинаний 1 круга.",
            },
            LevelPerkDef {
                id: "wizard_focus",
                archetype: "wizard",
                target_level: 3,
                name_ru: "Собранность (+1 AC)",
                summary_ru: "Постоянный бонус +1 к классу брони.",
            },
        ],
    }
}

/// Apply a level-up (`1 -> 2` or `2 -> 3`) and chosen perk card to `sheet`.
pub fn apply_level_up(
    sheet: &mut CharacterSheet,
    target_level: u8,
    perk_id: &str,
) -> Result<String, String> {
    if !(2..=3).contains(&target_level) || target_level <= sheet.level {
        return Err("недопустимый переход уровня".to_owned());
    }
    let arch = sheet.archetype.as_deref().unwrap_or("fighter");
    let perks = level_up_perks(arch, target_level);
    let perk = perks
        .iter()
        .find(|p| p.id == perk_id)
        .ok_or_else(|| format!("неизвестный перк '{perk_id}' для уровня {target_level}"))?;

    let con_mod = i32::from(sheet.abilities.modifier(Ability::Con));
    let base_hd = match arch {
        "fighter" => 6,
        "rogue" | "cleric" => 5,
        _ => 4,
    };
    let hp_gain = u16::try_from((base_hd + con_mod).max(2)).unwrap_or(4);
    sheet.level = target_level;
    sheet.hp_max = sheet.hp_max.saturating_add(hp_gain);
    sheet.hp_current = sheet
        .hp_current
        .saturating_add(i32::from(hp_gain))
        .min(i32::from(sheet.hp_max));
    sheet.proficiency_bonus = Srd2024.proficiency_bonus(target_level);
    sheet.perks.push(perk.id.to_owned());

    match perk.id {
        "fighter_tough" | "wizard_ward" => {
            sheet.hp_max = sheet.hp_max.saturating_add(4);
            sheet.hp_current = sheet.hp_current.saturating_add(4);
        }
        "fighter_bulwark" => {
            sheet.hp_max = sheet.hp_max.saturating_add(6);
            sheet.hp_current = sheet.hp_current.saturating_add(6);
        }
        "rogue_grit" | "cleric_vigor" => {
            sheet.hp_max = sheet.hp_max.saturating_add(5);
            sheet.hp_current = sheet.hp_current.saturating_add(5);
        }
        "fighter_defense" | "rogue_nimble" | "cleric_ward" | "wizard_focus" => {
            sheet.ac = sheet.ac.saturating_add(1).min(30);
        }
        "cleric_slot" | "wizard_slot" | "wizard_archmage" => {
            if let Some(tier) = sheet.spell_slots.iter_mut().find(|t| t.level == 1) {
                tier.total = tier.total.saturating_add(1);
            } else {
                sheet.spell_slots.push(SpellSlotTier {
                    level: 1,
                    total: 1,
                    used: 0,
                });
            }
        }
        "fighter_champion" => {
            *sheet
                .class_ability_uses
                .entry("action_surge".to_owned())
                .or_insert(0) += 1;
        }
        "rogue_shadow" => {
            *sheet
                .class_ability_uses
                .entry("sneak_strike".to_owned())
                .or_insert(0) += 1;
        }
        "cleric_radiance" => {
            *sheet
                .class_ability_uses
                .entry("bless_ally".to_owned())
                .or_insert(0) += 1;
        }
        _ => {}
    }

    Ok(format!(
        "{} достигает {}-го уровня (+{} HP, перк «{}»)",
        sheet.name, target_level, hp_gain, perk.name_ru
    ))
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

    #[test]
    fn enemy_attack_respects_ac_crit_and_fumble() {
        use rand::SeedableRng as _;
        use rand::rngs::StdRng;
        let low_ac = CharacterSheet::new(
            CharacterId("h1".into()),
            CampaignId("c1".into()),
            UserId(1),
            "Low",
            20,
            8,
        );
        let high_ac = CharacterSheet::new(
            CharacterId("h2".into()),
            CampaignId("c1".into()),
            UserId(2),
            "High",
            20,
            25,
        );
        let enemy = CombatEnemy {
            id: "gob-1".into(),
            name: "Гоблин".into(),
            hp_current: 7,
            hp_max: 7,
            ac: 15,
            to_hit: 4,
            damage_formula: "1d6+2".into(),
            damage_type: "slashing".into(),
            is_boss: false,
            phase: 1,
            max_phases: 1,
            telegraphed_attack: None,
            defeated: false,
        };
        let mut rng = StdRng::seed_from_u64(42);
        let mut hits_low = 0;
        let mut hits_high = 0;
        let mut saw_crit = false;
        let mut saw_fumble = false;
        for _ in 0..200 {
            let out_low = resolve_enemy_attack(&enemy, &low_ac, &mut rng);
            let out_high = resolve_enemy_attack(&enemy, &high_ac, &mut rng);
            if out_low.hit {
                hits_low += 1;
                assert!(out_low.damage >= 1);
            } else {
                assert_eq!(out_low.damage, 0);
            }
            if out_high.hit {
                hits_high += 1;
                assert!(out_high.critical);
            }
            saw_crit |= out_low.critical || out_high.critical;
            saw_fumble |= out_low.fumble || out_high.fumble;
        }
        assert!(hits_low > hits_high + 100);
        assert!(saw_crit && saw_fumble);
    }

    #[test]
    fn telegraphed_save_halves_or_evades_and_level_up_applies_perks() {
        use rand::SeedableRng as _;
        use rand::rngs::StdRng;
        let mut fighter = crate::pregens::build_pregen(
            crate::pregens::PregenArchetype::Fighter,
            CharacterId("f1".into()),
            CampaignId("c1".into()),
            UserId(1),
        );
        let mut rogue = crate::pregens::build_pregen(
            crate::pregens::PregenArchetype::Rogue,
            CharacterId("r1".into()),
            CampaignId("c1".into()),
            UserId(2),
        );
        let mut cleric = crate::pregens::build_pregen(
            crate::pregens::PregenArchetype::Cleric,
            CharacterId("cl1".into()),
            CampaignId("c1".into()),
            UserId(3),
        );
        let old_ac = fighter.ac;
        let old_hp = fighter.hp_max;
        assert!(apply_level_up(&mut fighter, 2, "fighter_defense").is_ok());
        assert_eq!(fighter.level, 2);
        assert_eq!(fighter.ac, old_ac + 1);
        assert!(fighter.hp_max > old_hp);
        // Reject duplicate/invalid level transition.
        assert!(apply_level_up(&mut fighter, 2, "fighter_tough").is_err());
        assert!(apply_level_up(&mut fighter, 4, "fighter_tough").is_err());
        assert!(apply_level_up(&mut fighter, 3, "fighter_bulwark").is_ok());
        assert_eq!(fighter.level, 3);

        assert!(apply_level_up(&mut cleric, 2, "cleric_slot").is_ok());
        assert_eq!(cleric.spell_slots[0].total, 3);

        assert!(apply_level_up(&mut rogue, 2, "rogue_evasion").is_ok());
        let atk = TelegraphedAttack {
            name: "Волна огня".into(),
            damage_formula: "4d6".into(),
            save_ability: Ability::Dex,
            save_dc: 5,
            description: "Огонь накрывает зал".into(),
        };
        let mut rng = StdRng::seed_from_u64(7);
        let mut evaded = 0;
        let mut halved = 0;
        for _ in 0..40 {
            let r_out = resolve_telegraphed_save(&atk, &rogue, &mut rng);
            let f_out = resolve_telegraphed_save(&atk, &fighter, &mut rng);
            if r_out.saved {
                assert_eq!(r_out.damage, 0);
                evaded += 1;
            }
            if f_out.saved {
                assert!(f_out.damage >= 1);
                halved += 1;
            }
        }
        assert!(evaded > 10 && halved > 10);
    }
}
