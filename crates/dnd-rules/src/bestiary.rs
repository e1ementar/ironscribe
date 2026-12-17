// crates/dnd-rules/src/bestiary.rs
//! SRD monster stat blocks (the `CC-BY-4.0` SRD) with Russian and English names.

use dnd_domain::model::AbilityScores;
use serde::{Deserialize, Serialize};

/// A single weapon or spell attack from a monster's action list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonsterAttack {
    /// Attack name, e.g. `Scimitar`.
    pub name: String,
    /// Attack bonus to hit.
    pub to_hit: i8,
    /// Damage formula in dice notation, e.g. `1d6+2`.
    pub damage_formula: String,
    /// Damage type, e.g. `slashing`.
    pub damage_type: String,
}

/// A full SRD monster stat block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonsterStatBlock {
    /// Stable identifier, e.g. `goblin`.
    pub id: String,
    /// Monster name in Russian.
    pub name_ru: String,
    /// Monster name in English.
    pub name_en: String,
    /// Challenge rating, e.g. `1/4`.
    pub cr: String,
    /// Armor class.
    pub ac: u8,
    /// Maximum hit points.
    pub hp_max: u16,
    /// Walking speed in feet.
    pub speed_ft: u16,
    /// Ability scores.
    pub abilities: AbilityScores,
    /// Attacks the monster can make.
    pub attacks: Vec<MonsterAttack>,
    /// Special traits and abilities.
    pub traits: Vec<String>,
}

fn attack(name: &str, to_hit: i8, damage_formula: &str, damage_type: &str) -> MonsterAttack {
    MonsterAttack {
        name: name.to_owned(),
        to_hit,
        damage_formula: damage_formula.to_owned(),
        damage_type: damage_type.to_owned(),
    }
}

/// The six starting SRD monsters, with clean Russian and English names.
#[must_use]
// `srd_bestiary` repeats the module name; it is the crate's public entry point.
#[allow(clippy::module_name_repetitions)]
pub fn srd_bestiary() -> Vec<MonsterStatBlock> {
    vec![
        MonsterStatBlock {
            id: "goblin".to_owned(),
            name_ru: "Гоблин".to_owned(),
            name_en: "Goblin".to_owned(),
            cr: "1/4".to_owned(),
            ac: 15,
            hp_max: 7,
            speed_ft: 30,
            abilities: AbilityScores::new(8, 14, 10, 10, 8, 8),
            attacks: vec![
                attack("Scimitar", 4, "1d6+2", "slashing"),
                attack("Shortbow", 4, "1d6+2", "piercing"),
            ],
            traits: vec!["Nimble Escape".to_owned()],
        },
        MonsterStatBlock {
            id: "skeleton".to_owned(),
            name_ru: "Скелет".to_owned(),
            name_en: "Skeleton".to_owned(),
            cr: "1/4".to_owned(),
            ac: 13,
            hp_max: 13,
            speed_ft: 30,
            abilities: AbilityScores::new(6, 14, 16, 6, 8, 5),
            attacks: vec![
                attack("Shortsword", 4, "1d6+2", "piercing"),
                attack("Shortbow", 4, "1d6+2", "piercing"),
            ],
            traits: vec![
                "Damage Vulnerabilities: bludgeoning".to_owned(),
                "Damage Immunities: poison".to_owned(),
            ],
        },
        MonsterStatBlock {
            id: "wolf".to_owned(),
            name_ru: "Волк".to_owned(),
            name_en: "Wolf".to_owned(),
            cr: "1/8".to_owned(),
            ac: 13,
            hp_max: 11,
            speed_ft: 40,
            abilities: AbilityScores::new(15, 15, 12, 3, 12, 6),
            attacks: vec![attack("Bite", 4, "1d4+2", "piercing")],
            traits: vec![
                "Keen Hearing and Smell".to_owned(),
                "Pack Tactics".to_owned(),
            ],
        },
        MonsterStatBlock {
            id: "bandit".to_owned(),
            name_ru: "Бандит".to_owned(),
            name_en: "Bandit".to_owned(),
            cr: "1/8".to_owned(),
            ac: 13,
            hp_max: 11,
            speed_ft: 30,
            abilities: AbilityScores::new(11, 12, 12, 10, 10, 10),
            attacks: vec![
                attack("Scimitar", 3, "1d6+1", "slashing"),
                attack("Light Crossbow", 3, "1d8+1", "piercing"),
            ],
            traits: Vec::new(),
        },
        MonsterStatBlock {
            id: "orc".to_owned(),
            name_ru: "Орк".to_owned(),
            name_en: "Orc".to_owned(),
            cr: "1/2".to_owned(),
            ac: 16,
            hp_max: 15,
            speed_ft: 30,
            abilities: AbilityScores::new(16, 12, 16, 7, 10, 7),
            attacks: vec![
                attack("Greataxe", 5, "1d12+3", "slashing"),
                attack("Javelin", 5, "1d6+3", "piercing"),
            ],
            traits: vec!["Aggressive".to_owned()],
        },
        MonsterStatBlock {
            id: "cultist".to_owned(),
            name_ru: "Культист".to_owned(),
            name_en: "Cultist".to_owned(),
            cr: "1/8".to_owned(),
            ac: 12,
            hp_max: 9,
            speed_ft: 30,
            abilities: AbilityScores::new(11, 12, 10, 10, 11, 10),
            attacks: vec![
                attack("Scimitar", 3, "1d6+1", "slashing"),
                attack("Sacred Flame", 2, "1d8+1", "radiant"),
            ],
            traits: vec!["Dark Devotion".to_owned()],
        },
    ]
}

/// Look up a monster by id, English name, or Russian name (case-insensitive).
#[must_use]
pub fn find_monster(query: &str) -> Option<MonsterStatBlock> {
    let q = query.trim().to_lowercase();
    srd_bestiary()
        .into_iter()
        .find(|m| m.id == q || m.name_en.to_lowercase() == q || m.name_ru.to_lowercase() == q)
}

#[cfg(test)]
mod tests {
    use super::*;
    // Damage formulas must be valid dice expressions.
    use dnd_domain::dice::DiceExpression;

    #[test]
    fn srd_bestiary_contains_the_six_srd_monsters() {
        let monsters = srd_bestiary();
        assert_eq!(monsters.len(), 6);
        let ids: Vec<&str> = monsters.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["goblin", "skeleton", "wolf", "bandit", "orc", "cultist"]
        );
    }

    #[test]
    fn every_monster_has_clean_names_and_valid_formulas() {
        for m in srd_bestiary() {
            assert_ne!(m.name_ru.trim(), "");
            assert_ne!(m.name_en.trim(), "");
            assert!(m.hp_max > 0 && m.speed_ft > 0 && m.ac >= 10);
            assert_ne!(m.attacks, []);
            for atk in &m.attacks {
                assert!(
                    DiceExpression::parse(&atk.damage_formula).is_ok(),
                    "{}: bad formula {}",
                    m.name_en,
                    atk.damage_formula
                );
            }
        }
    }

    #[test]
    fn find_monster_matches_id_and_both_names() {
        assert!(find_monster("goblin").is_some());
        assert!(find_monster("GOBLIN").is_some());
        assert!(find_monster("Гоблин").is_some());
        assert!(find_monster("  Wolf  ").is_some());
        assert!(find_monster("Орк").is_some());
        assert!(find_monster("Cultist").is_some());
        assert!(find_monster("dragon").is_none());
    }
}
