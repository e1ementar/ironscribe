//! Rules engines for D&D 5e on top of [`dnd_domain::model`].
//!
//! Three profiles:
//! - [`Srd2014`]: SRD 5.1 (2014) tables.
//! - [`Srd2024`]: SRD 5.2 (2024): each level of exhaustion gives -2 to d20 tests.
//! - [`RulesLite`]: simplified progression for casual play.

pub mod bestiary;
pub mod combat;
pub mod import;
pub mod pregens;

use dnd_domain::model::{Ability, Advantage, CharacterSheet, Condition, RulesetKind, Skill};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuleViolation {
    #[error("level {level} out of range 1..=20")]
    LevelOutOfRange { level: u8 },
    #[error("hp_max must be > 0")]
    HpMaxNotPositive,
    #[error("hp_current {current} cannot be negative")]
    HpCurrentNegative { current: i32 },
    #[error("hp_current {current} exceeds limit {limit} (hp_max + temp_hp)")]
    HpCurrentTooHigh { current: i32, limit: i32 },
    #[error("AC {ac} out of range 1..=30")]
    AcOutOfRange { ac: u8 },
    #[error("ability {} score {score} out of range 1..=30", ability_name(*.ability))]
    AbilityScoreOutOfRange { ability: Ability, score: u8 },
    #[error("proficiency_bonus {found} != expected {expected} for this level")]
    ProficiencyBonusMismatch { expected: u8, found: u8 },
    #[error("spell slot level {level} out of range 1..=9")]
    SpellSlotLevelOutOfRange { level: u8 },
    #[error("spell slot tier {level}: used {used} > total {total}")]
    SpellSlotUsedExceedsTotal { level: u8, used: u8, total: u8 },
    #[error("exhaustion levels {levels} > 6")]
    ExhaustionTooHigh { levels: u8 },
}

const ABILITIES: [Ability; 6] = [
    Ability::Str,
    Ability::Dex,
    Ability::Con,
    Ability::Int,
    Ability::Wis,
    Ability::Cha,
];

const fn ability_name(a: Ability) -> &'static str {
    match a {
        Ability::Str => "STR",
        Ability::Dex => "DEX",
        Ability::Con => "CON",
        Ability::Int => "INT",
        Ability::Wis => "WIS",
        Ability::Cha => "CHA",
    }
}

const fn srd_proficiency_bonus(level: u8) -> u8 {
    match level {
        0..=4 => 2,
        5..=8 => 3,
        9..=12 => 4,
        13..=16 => 5,
        _ => 6,
    }
}

const fn rules_lite_proficiency_bonus(level: u8) -> u8 {
    match level {
        0..=9 => 2,
        10..=16 => 3,
        _ => 4,
    }
}

fn srd2024_exhaustion_penalty(level: u8) -> i16 {
    -2 * i16::from(level.min(6))
}

/// SRD 5.1 (2014) exhaustion applies disadvantage/speed/HP-max effects rather than
/// a flat numeric d20 penalty.
const fn srd2014_exhaustion_penalty(_level: u8) -> i16 {
    0
}

fn rules_lite_exhaustion_penalty(level: u8) -> i16 {
    -i16::from(level.min(5))
}

fn d20_formula(modifier: i16, advantage: Advantage) -> String {
    let dice = match advantage {
        Advantage::Normal => "1d20",
        Advantage::Advantage => "2d20kh1",
        Advantage::Disadvantage => "2d20kl1",
    };
    match modifier {
        0 => dice.to_owned(),
        m if m > 0 => format!("{dice}+{m}"),
        m => format!("{dice}{m}"),
    }
}

fn validate_core(sheet: &CharacterSheet) -> Vec<RuleViolation> {
    let mut v = Vec::new();
    if !(1..=20).contains(&sheet.level) {
        v.push(RuleViolation::LevelOutOfRange { level: sheet.level });
    }
    if sheet.hp_max == 0 {
        v.push(RuleViolation::HpMaxNotPositive);
    }
    if sheet.hp_current < 0 {
        v.push(RuleViolation::HpCurrentNegative {
            current: sheet.hp_current,
        });
    }
    let hp_limit = i32::from(sheet.hp_max) + i32::from(sheet.temp_hp);
    if sheet.hp_current > hp_limit {
        v.push(RuleViolation::HpCurrentTooHigh {
            current: sheet.hp_current,
            limit: hp_limit,
        });
    }
    if !(1..=30).contains(&sheet.ac) {
        v.push(RuleViolation::AcOutOfRange { ac: sheet.ac });
    }
    for ability in ABILITIES {
        let score = sheet.abilities.ability(ability);
        if !(1..=30).contains(&score) {
            v.push(RuleViolation::AbilityScoreOutOfRange { ability, score });
        }
    }
    for tier in &sheet.spell_slots {
        if !(1..=9).contains(&tier.level) {
            v.push(RuleViolation::SpellSlotLevelOutOfRange { level: tier.level });
        }
        if tier.used > tier.total {
            v.push(RuleViolation::SpellSlotUsedExceedsTotal {
                level: tier.level,
                used: tier.used,
                total: tier.total,
            });
        }
    }
    let exhaustion_from_cond = u8::try_from(
        sheet
            .conditions
            .iter()
            .filter(|c| **c == Condition::Exhaustion)
            .count(),
    )
    .unwrap_or(u8::MAX);
    let exhaustion = sheet.exhaustion_level.max(exhaustion_from_cond);
    if exhaustion > 6 {
        v.push(RuleViolation::ExhaustionTooHigh { levels: exhaustion });
    }
    v
}

pub trait Ruleset: Send + Sync {
    fn kind(&self) -> RulesetKind;
    fn proficiency_bonus(&self, level: u8) -> u8;
    fn skill_modifier(&self, sheet: &CharacterSheet, skill: Skill) -> i16;
    fn saving_throw_modifier(&self, sheet: &CharacterSheet, ability: Ability) -> i16;
    fn validate_sheet(&self, sheet: &CharacterSheet) -> Result<(), Vec<RuleViolation>>;
    fn exhaustion_penalty(&self, exhaustion_level: u8) -> i16;
    fn build_d20_formula(&self, modifier: i16, advantage: Advantage) -> String;
    /// Whether the ruleset imposes disadvantage from exhaustion on ability checks or saves.
    fn exhaustion_disadvantage(&self, exhaustion_level: u8, is_save: bool) -> bool {
        self.kind() == RulesetKind::Srd2014
            && ((!is_save && exhaustion_level >= 1) || (is_save && exhaustion_level >= 3))
    }
}

fn proficient(sheet: &CharacterSheet, base: i16, is_proficient: bool) -> i16 {
    if is_proficient {
        base + i16::from(sheet.proficiency_bonus)
    } else {
        base
    }
}

macro_rules! ruleset {
    ($name:ident, $kind:expr, $prof:expr, $exh:expr) => {
        #[doc = concat!("Rules engine: ", stringify!($name), ".")]
        #[derive(Debug, Clone, Copy, Default)]
        pub struct $name;

        impl Ruleset for $name {
            fn kind(&self) -> RulesetKind {
                $kind
            }

            fn proficiency_bonus(&self, level: u8) -> u8 {
                $prof(level)
            }

            fn skill_modifier(&self, sheet: &CharacterSheet, skill: Skill) -> i16 {
                let base = i16::from(sheet.abilities.modifier(skill.ability()));
                proficient(sheet, base, sheet.has_proficiency(skill))
            }

            fn saving_throw_modifier(&self, sheet: &CharacterSheet, ability: Ability) -> i16 {
                let base = i16::from(sheet.abilities.modifier(ability));
                proficient(sheet, base, sheet.has_save_proficiency(ability))
            }

            fn validate_sheet(&self, sheet: &CharacterSheet) -> Result<(), Vec<RuleViolation>> {
                let mut violations = validate_core(sheet);
                let expected = self.proficiency_bonus(sheet.level);
                if sheet.proficiency_bonus != expected {
                    violations.push(RuleViolation::ProficiencyBonusMismatch {
                        expected,
                        found: sheet.proficiency_bonus,
                    });
                }
                if violations.is_empty() {
                    Ok(())
                } else {
                    Err(violations)
                }
            }

            fn exhaustion_penalty(&self, exhaustion_level: u8) -> i16 {
                $exh(exhaustion_level)
            }

            fn build_d20_formula(&self, modifier: i16, advantage: Advantage) -> String {
                d20_formula(modifier, advantage)
            }
        }
    };
}

ruleset!(
    Srd2014,
    RulesetKind::Srd2014,
    srd_proficiency_bonus,
    srd2014_exhaustion_penalty
);
ruleset!(
    Srd2024,
    RulesetKind::Srd2024,
    srd_proficiency_bonus,
    srd2024_exhaustion_penalty
);
ruleset!(
    RulesLite,
    RulesetKind::RulesLite,
    rules_lite_proficiency_bonus,
    rules_lite_exhaustion_penalty
);

#[must_use]
pub fn create_ruleset(kind: RulesetKind) -> Box<dyn Ruleset> {
    match kind {
        RulesetKind::Srd2014 => Box::new(Srd2014),
        RulesetKind::Srd2024 => Box::new(Srd2024),
        RulesetKind::RulesLite => Box::new(RulesLite),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dnd_domain::model::{AbilityScores, CampaignId, CharacterId, SpellSlotTier, UserId};

    fn sheet(level: u8, pb: u8) -> CharacterSheet {
        let mut s = CharacterSheet::new(
            CharacterId("c1".into()),
            CampaignId("camp1".into()),
            UserId(1),
            "Tester",
            12,
            15,
        );
        s.level = level;
        s.proficiency_bonus = pb;
        s.abilities = AbilityScores::new(16, 14, 13, 10, 12, 9);
        s
    }

    #[test]
    fn srd_proficiency_table_2014_and_2024() {
        for rs in [
            create_ruleset(RulesetKind::Srd2014),
            create_ruleset(RulesetKind::Srd2024),
        ] {
            assert_eq!(rs.proficiency_bonus(1), 2);
            assert_eq!(rs.proficiency_bonus(5), 3);
            assert_eq!(rs.proficiency_bonus(9), 4);
            assert_eq!(rs.proficiency_bonus(13), 5);
            assert_eq!(rs.proficiency_bonus(17), 6);
        }
    }

    #[test]
    fn skill_and_save_modifiers_add_proficiency() {
        let rs = create_ruleset(RulesetKind::Srd2024);
        let mut s = sheet(5, 3);
        s.skill_proficiencies = vec![Skill::Athletics, Skill::Arcana];
        s.saving_throw_proficiencies = vec![Ability::Con];

        assert_eq!(rs.skill_modifier(&s, Skill::Athletics), 6);
        assert_eq!(rs.skill_modifier(&s, Skill::Arcana), 3);
        assert_eq!(rs.skill_modifier(&s, Skill::Stealth), 2);
        assert_eq!(rs.saving_throw_modifier(&s, Ability::Con), 4);
        assert_eq!(rs.saving_throw_modifier(&s, Ability::Wis), 1);
    }

    #[test]
    fn exhaustion_penalties_differ_by_ruleset() {
        let r14 = create_ruleset(RulesetKind::Srd2014);
        let r24 = create_ruleset(RulesetKind::Srd2024);
        let lite = create_ruleset(RulesetKind::RulesLite);

        assert_eq!(r24.exhaustion_penalty(3), -6);
        assert_eq!(r14.exhaustion_penalty(1), 0);
        assert_eq!(lite.exhaustion_penalty(3), -3);
    }

    #[test]
    fn d20_formula_builds_correct_expressions() {
        let rs = create_ruleset(RulesetKind::Srd2024);
        assert_eq!(rs.build_d20_formula(0, Advantage::Normal), "1d20");
        assert_eq!(rs.build_d20_formula(5, Advantage::Normal), "1d20+5");
        assert_eq!(rs.build_d20_formula(-1, Advantage::Normal), "1d20-1");
        assert_eq!(rs.build_d20_formula(3, Advantage::Advantage), "2d20kh1+3");
        assert_eq!(
            rs.build_d20_formula(-2, Advantage::Disadvantage),
            "2d20kl1-2"
        );
    }

    #[test]
    fn validate_reports_violations() {
        let rs = create_ruleset(RulesetKind::Srd2024);
        let mut s = sheet(25, 6);
        s.hp_max = 0;
        s.ac = 31;
        s.spell_slots = vec![SpellSlotTier {
            level: 10,
            total: 1,
            used: 2,
        }];
        let errs = rs.validate_sheet(&s).unwrap_err();
        assert!(
            errs.iter()
                .any(|v| matches!(v, RuleViolation::LevelOutOfRange { level: 25 }))
        );
        assert!(
            errs.iter()
                .any(|v| matches!(v, RuleViolation::HpMaxNotPositive))
        );
        assert!(
            errs.iter()
                .any(|v| matches!(v, RuleViolation::AcOutOfRange { ac: 31 }))
        );
        assert!(
            errs.iter()
                .any(|v| matches!(v, RuleViolation::SpellSlotLevelOutOfRange { level: 10 }))
        );
        assert!(
            errs.iter()
                .any(|v| matches!(v, RuleViolation::SpellSlotUsedExceedsTotal { .. }))
        );
    }
}
