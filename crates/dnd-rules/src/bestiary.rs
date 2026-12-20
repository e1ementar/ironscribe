// crates/dnd-rules/src/bestiary.rs
//! SRD monster stat blocks (the `CC-BY-4.0` SRD) with Russian and English names.

use dnd_domain::model::AbilityScores;
use dnd_domain::scenario::CombatEnemy;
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
#[allow(clippy::module_name_repetitions, clippy::too_many_lines)]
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
            abilities: AbilityScores::new(10, 14, 15, 6, 8, 5),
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
            cr: "1/4".to_owned(),
            ac: 13,
            hp_max: 11,
            speed_ft: 40,
            abilities: AbilityScores::new(12, 15, 12, 3, 12, 6),
            attacks: vec![attack("Bite", 4, "2d4+2", "piercing")],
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
            ac: 12,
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
            ac: 13,
            hp_max: 15,
            speed_ft: 30,
            abilities: AbilityScores::new(16, 12, 16, 7, 11, 10),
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
            attacks: vec![attack("Scimitar", 3, "1d6+1", "slashing")],
            traits: vec!["Dark Devotion".to_owned()],
        },
        MonsterStatBlock {
            id: "bugbear".to_owned(),
            name_ru: "Багбир".to_owned(),
            name_en: "Bugbear".to_owned(),
            cr: "1".to_owned(),
            ac: 16,
            hp_max: 27,
            speed_ft: 30,
            abilities: AbilityScores::new(15, 14, 13, 8, 11, 9),
            attacks: vec![
                attack("Morningstar", 4, "2d8+2", "piercing"),
                attack("Javelin", 4, "1d6+2", "piercing"),
            ],
            traits: vec!["Brute".to_owned(), "Surprise Attack".to_owned()],
        },
        MonsterStatBlock {
            id: "ogre".to_owned(),
            name_ru: "Огр".to_owned(),
            name_en: "Ogre".to_owned(),
            cr: "2".to_owned(),
            ac: 11,
            hp_max: 59,
            speed_ft: 40,
            abilities: AbilityScores::new(19, 8, 16, 5, 7, 7),
            attacks: vec![
                attack("Greatclub", 6, "2d8+4", "bludgeoning"),
                attack("Javelin", 6, "2d6+4", "piercing"),
            ],
            traits: Vec::new(),
        },
        MonsterStatBlock {
            id: "cult_fanatic".to_owned(),
            name_ru: "Фанатик культа".to_owned(),
            name_en: "Cult Fanatic".to_owned(),
            cr: "2".to_owned(),
            ac: 13,
            hp_max: 33,
            speed_ft: 30,
            abilities: AbilityScores::new(11, 14, 12, 10, 13, 14),
            attacks: vec![attack("Dagger", 4, "1d4+2", "piercing")],
            traits: vec!["Dark Devotion".to_owned(), "Spellcasting".to_owned()],
        },
        MonsterStatBlock {
            id: "wight".to_owned(),
            name_ru: "Умертвие".to_owned(),
            name_en: "Wight".to_owned(),
            cr: "3".to_owned(),
            ac: 14,
            hp_max: 45,
            speed_ft: 30,
            abilities: AbilityScores::new(15, 14, 16, 10, 13, 15),
            attacks: vec![
                attack("Longsword", 4, "1d8+2", "slashing"),
                attack("Life Drain", 4, "1d6+2", "necrotic"),
            ],
            traits: vec!["Sunlight Sensitivity".to_owned()],
        },
    ]
}

/// Convert an SRD monster template into a live [`CombatEnemy`] instance.
#[must_use]
pub fn to_combat_enemy(
    monster: &MonsterStatBlock,
    instance_id: impl Into<String>,
    is_boss: bool,
) -> CombatEnemy {
    let primary = monster.attacks.first();
    let (to_hit, damage_formula, damage_type) = match primary {
        Some(atk) => (
            atk.to_hit,
            atk.damage_formula.clone(),
            atk.damage_type.clone(),
        ),
        None => (3, "1d6+1".to_owned(), "bludgeoning".to_owned()),
    };
    CombatEnemy {
        id: instance_id.into(),
        name: monster.name_ru.clone(),
        hp_current: i32::from(monster.hp_max),
        hp_max: monster.hp_max,
        ac: monster.ac,
        to_hit,
        damage_formula,
        damage_type,
        is_boss,
        phase: 1,
        max_phases: if is_boss { 2 } else { 1 },
        telegraphed_attack: None,
        defeated: false,
    }
}

/// Pick a balanced SRD boss stat block for a given party level (`1..=3+`).
#[must_use]
pub fn boss_template_for_level(party_level: u8) -> MonsterStatBlock {
    let id = match party_level {
        0..=1 => "bugbear",
        2 => "cult_fanatic",
        _ => "wight",
    };
    find_monster(id).unwrap_or_else(|| srd_bestiary().remove(0))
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
    fn srd_bestiary_contains_starter_and_boss_srd_monsters() {
        let monsters = srd_bestiary();
        assert_eq!(monsters.len(), 10);
        let ids: Vec<&str> = monsters.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "goblin",
                "skeleton",
                "wolf",
                "bandit",
                "orc",
                "cultist",
                "bugbear",
                "ogre",
                "cult_fanatic",
                "wight"
            ]
        );
        let boss = to_combat_enemy(&boss_template_for_level(1), "boss-1", true);
        assert!(boss.is_boss);
        assert_eq!(boss.max_phases, 2);
        assert!(boss.is_alive());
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
