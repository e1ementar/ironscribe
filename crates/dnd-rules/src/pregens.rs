//! Starter pre-generated level 1 heroes for the MVP one-shot.

use dnd_domain::model::{
    Ability, AbilityScores, CampaignId, CharacterId, CharacterSheet, Item, Skill, SpellSlotTier,
    UserId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PregenArchetype {
    Fighter,
    Rogue,
    Cleric,
    Wizard,
}

impl PregenArchetype {
    pub const ALL: [Self; 4] = [Self::Fighter, Self::Rogue, Self::Cleric, Self::Wizard];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Fighter => "fighter",
            Self::Rogue => "rogue",
            Self::Cleric => "cleric",
            Self::Wizard => "wizard",
        }
    }

    #[must_use]
    pub const fn display_name_ru(self) -> &'static str {
        match self {
            Self::Fighter => "Торин (Воин)",
            Self::Rogue => "Лира (Плут)",
            Self::Cleric => "Бран (Жрец)",
            Self::Wizard => "Элара (Маг)",
        }
    }
}

#[must_use]
pub fn build_pregen(
    archetype: PregenArchetype,
    id: CharacterId,
    campaign_id: CampaignId,
    owner: UserId,
) -> CharacterSheet {
    match archetype {
        PregenArchetype::Fighter => {
            let mut s = CharacterSheet::new(id, campaign_id, owner, "Торин", 12, 16);
            s.abilities = AbilityScores::new(16, 12, 14, 10, 12, 8);
            s.skill_proficiencies = vec![Skill::Athletics, Skill::Perception, Skill::Intimidation];
            s.saving_throw_proficiencies = vec![Ability::Str, Ability::Con];
            s.inventory = vec![
                Item {
                    name: "Длинный меч".into(),
                    quantity: 1,
                    notes: Some("1d8 рубящий".into()),
                },
                Item {
                    name: "Щит".into(),
                    quantity: 1,
                    notes: Some("+2 к AC".into()),
                },
            ];
            s
        }
        PregenArchetype::Rogue => {
            let mut s = CharacterSheet::new(id, campaign_id, owner, "Лира", 9, 14);
            s.abilities = AbilityScores::new(8, 16, 12, 14, 12, 14);
            s.skill_proficiencies = vec![
                Skill::Stealth,
                Skill::SleightOfHand,
                Skill::Perception,
                Skill::Deception,
            ];
            s.saving_throw_proficiencies = vec![Ability::Dex, Ability::Int];
            s.inventory = vec![
                Item {
                    name: "Кинжал".into(),
                    quantity: 2,
                    notes: Some("1d4 колющий".into()),
                },
                Item {
                    name: "Воровские инструменты".into(),
                    quantity: 1,
                    notes: Some("Отмычки".into()),
                },
            ];
            s
        }
        PregenArchetype::Cleric => {
            let mut s = CharacterSheet::new(id, campaign_id, owner, "Бран", 10, 16);
            s.abilities = AbilityScores::new(14, 10, 14, 10, 16, 12);
            s.skill_proficiencies = vec![Skill::Insight, Skill::Medicine, Skill::Religion];
            s.saving_throw_proficiencies = vec![Ability::Wis, Ability::Cha];
            s.spell_slots = vec![SpellSlotTier {
                level: 1,
                total: 2,
                used: 0,
            }];
            s.inventory = vec![
                Item {
                    name: "Булава".into(),
                    quantity: 1,
                    notes: Some("1d6 дробящий".into()),
                },
                Item {
                    name: "Священный символ".into(),
                    quantity: 1,
                    notes: None,
                },
            ];
            s
        }
        PregenArchetype::Wizard => {
            let mut s = CharacterSheet::new(id, campaign_id, owner, "Элара", 7, 12);
            s.abilities = AbilityScores::new(8, 14, 12, 16, 12, 10);
            s.skill_proficiencies = vec![Skill::Arcana, Skill::Investigation, Skill::History];
            s.saving_throw_proficiencies = vec![Ability::Int, Ability::Wis];
            s.spell_slots = vec![SpellSlotTier {
                level: 1,
                total: 2,
                used: 0,
            }];
            s.inventory = vec![
                Item {
                    name: "Книга заклинаний".into(),
                    quantity: 1,
                    notes: None,
                },
                Item {
                    name: "Боевой посох".into(),
                    quantity: 1,
                    notes: Some("1d6 дробящий".into()),
                },
            ];
            s
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Ruleset, Srd2024};

    #[test]
    fn all_starter_pregens_pass_srd2024_validation() {
        let rules = Srd2024;
        for archetype in PregenArchetype::ALL {
            let sheet = build_pregen(
                archetype,
                CharacterId(format!("pregen-{}", archetype.id())),
                CampaignId("camp-1".into()),
                UserId(1),
            );
            assert_eq!(rules.validate_sheet(&sheet), Ok(()));
        }
    }
}
