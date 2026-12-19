// crates/dnd-rules/src/import.rs
//! Import of character sheets from external JSON sources into Ironscribe.
//!
//! [`import_character_json`] auto-detects three formats:
//!
//! 1. Native Ironscribe [`CharacterSheet`] JSON — the payload's `campaign_id`
//!    and `owner` are overridden by the caller-supplied tenant/user.
//! 2. Foundry VTT `dnd5e` actor export — `name`, `system.abilities.*.value`,
//!    `system.attributes.hp.{value,max}`, `system.attributes.ac.value`, and
//!    `system.details.level` (or the sum of class item levels).
//! 3. D&D Beyond character JSON, top-level or wrapped in `data` — `name`,
//!    `stats` (ids 1..=6 map to STR..CHA), `classes` (levels summed), and
//!    `baseHitPoints`.
//!
//! Imported sheets are clamped to legal ranges (level 1..=20, abilities
//! 1..=30, AC 1..=30, `hp_max` >= 1) and receive the SRD proficiency bonus
//! for their level.

use dnd_domain::model::{AbilityScores, CampaignId, CharacterId, CharacterSheet, UserId};
use serde_json::Value;

/// Hard cap on the import payload size, in bytes (anti-DoS).
pub const MAX_IMPORT_BYTES: usize = 256 * 1024;

/// Failure modes of [`import_character_json`].
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// Payload is larger than [`MAX_IMPORT_BYTES`].
    #[error("payload exceeds {MAX_IMPORT_BYTES} bytes")]
    PayloadTooLarge,
    /// Payload is not valid JSON.
    #[error("invalid JSON: {0}")]
    InvalidJson(#[from] serde_json::Error),
    /// Payload matches none of the supported character formats.
    #[error("unsupported character format")]
    UnsupportedFormat,
    /// Character data is invalid, e.g. an empty or control-laden name.
    #[error("invalid character: {0}")]
    InvalidCharacter(String),
}

/// Imports a character sheet from `raw` JSON, auto-detecting the source
/// format: a native Ironscribe sheet, a Foundry VTT `dnd5e` actor export, or
/// a D&D Beyond character (top-level or wrapped in `data`).
///
/// For the native format, `campaign_id` and `owner` embedded in the payload
/// are overridden by the caller-supplied values for tenant safety. Externally
/// sourced sheets get a deterministic `import-<hash>` id, so re-importing the
/// same payload updates the same character instead of duplicating it.
///
/// # Errors
///
/// Returns [`ImportError::PayloadTooLarge`] if `raw` exceeds
/// [`MAX_IMPORT_BYTES`], [`ImportError::InvalidJson`] if `raw` is not valid
/// JSON, [`ImportError::UnsupportedFormat`] if no format matches, and
/// [`ImportError::InvalidCharacter`] if the character name is empty or
/// contains control characters.
pub fn import_character_json(
    raw: &str,
    campaign_id: CampaignId,
    owner: UserId,
) -> Result<CharacterSheet, ImportError> {
    if raw.len() > MAX_IMPORT_BYTES {
        return Err(ImportError::PayloadTooLarge);
    }
    let value: Value = serde_json::from_str(raw)?;

    // Tenant-scoped FNV-1a over campaign_id + raw payload: deterministic per campaign,
    // preventing cross-campaign primary-key collisions on characters.id.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in campaign_id
        .0
        .bytes()
        .chain(std::iter::once(0xff))
        .chain(raw.bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3_u64);
    }
    let generated_id = CharacterId(format!("import-{hash:016x}"));

    let mut sheet = if value
        .pointer("/system/abilities")
        .and_then(Value::as_object)
        .is_some()
    {
        foundry_sheet(&value, &generated_id)
    } else if let Some(source) = beyond_source(&value) {
        beyond_sheet(source, &generated_id)
    } else {
        // Native Ironscribe format: anything that deserializes as a sheet.
        let mut native = serde_json::from_str::<CharacterSheet>(raw)
            .map_err(|_| ImportError::UnsupportedFormat)?;
        if native.campaign_id != campaign_id || native.id.0.trim().is_empty() {
            native.id = generated_id;
        }
        native
    };
    sheet.campaign_id = campaign_id;
    sheet.owner = owner;
    validate(sheet)
}

// ---------------------------------------------------------------------------
// Format detection
// ---------------------------------------------------------------------------

/// Returns the D&D Beyond source object: the payload itself when it carries a
/// `stats` array, or the object wrapped in `data`.
fn beyond_source(value: &Value) -> Option<&Value> {
    if value.get("stats").and_then(Value::as_array).is_some() {
        return Some(value);
    }
    let wrapped = value.get("data")?;
    wrapped
        .get("stats")
        .and_then(Value::as_array)
        .is_some()
        .then_some(wrapped)
}

// ---------------------------------------------------------------------------
// Foundry VTT dnd5e
// ---------------------------------------------------------------------------

fn foundry_sheet(value: &Value, id: &CharacterId) -> CharacterSheet {
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let hp_max = json_int(value, "/system/attributes/hp/max")
        .and_then(|n| u16::try_from(n).ok())
        .unwrap_or(1)
        .max(1);
    let hp_current = json_int(value, "/system/attributes/hp/value")
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(i32::from(hp_max));
    let ac = json_int(value, "/system/attributes/ac/value")
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(10);
    let mut sheet = CharacterSheet::new(
        id.clone(),
        CampaignId(String::new()),
        UserId(0),
        name,
        hp_max,
        ac,
    );
    sheet.abilities = AbilityScores::new(
        foundry_ability(value, "str"),
        foundry_ability(value, "dex"),
        foundry_ability(value, "con"),
        foundry_ability(value, "int"),
        foundry_ability(value, "wis"),
        foundry_ability(value, "cha"),
    );
    sheet.hp_current = hp_current;
    sheet.level = foundry_level(value);
    sheet
}

fn foundry_ability(value: &Value, key: &str) -> u8 {
    let raw = json_int(value, &format!("/system/abilities/{key}/value")).unwrap_or(10);
    u8::try_from(raw.clamp(1, 30)).unwrap_or(10)
}

fn foundry_level(value: &Value) -> u8 {
    if let Some(level) = json_int(value, "/system/details/level") {
        return u8::try_from(level.clamp(1, 20)).unwrap_or(1);
    }
    let class_levels: i64 = value
        .get("items")
        .and_then(Value::as_array)
        .map_or(0, |items| {
            items
                .iter()
                .filter(|item| {
                    item.get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind == "class")
                })
                .filter_map(|item| {
                    json_int(item, "/system/levels").or_else(|| json_int(item, "/data/levels"))
                })
                .sum()
        });
    u8::try_from(class_levels.clamp(1, 20)).unwrap_or(1)
}

// ---------------------------------------------------------------------------
// D&D Beyond
// ---------------------------------------------------------------------------

fn beyond_sheet(source: &Value, id: &CharacterId) -> CharacterSheet {
    let name = source
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut scores = [10_u8; 6]; // stat ids 1..=6 map to STR..CHA
    if let Some(stats) = source.get("stats").and_then(Value::as_array) {
        for stat in stats {
            let Some(raw_id) = stat.get("id").and_then(Value::as_i64) else {
                continue;
            };
            let Ok(index) = usize::try_from(raw_id) else {
                continue;
            };
            if !(1..=6).contains(&index) {
                continue;
            }
            let score = stat
                .get("score")
                .or_else(|| stat.get("value"))
                .and_then(Value::as_i64)
                .and_then(|n| u8::try_from(n).ok())
                .unwrap_or(10);
            scores[index - 1] = score;
        }
    }
    let [
        strength,
        dexterity,
        constitution,
        intelligence,
        wisdom,
        charisma,
    ] = scores;
    let class_levels: i64 = source
        .get("classes")
        .and_then(Value::as_array)
        .map_or(0, |classes| {
            classes
                .iter()
                .filter_map(|class| class.get("level").and_then(Value::as_i64))
                .sum()
        });
    let hp_max = u16::try_from(
        source
            .get("baseHitPoints")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
    )
    .unwrap_or(1)
    .max(1);
    let mut sheet = CharacterSheet::new(
        id.clone(),
        CampaignId(String::new()),
        UserId(0),
        name,
        hp_max,
        10,
    );
    sheet.abilities = AbilityScores::new(
        strength,
        dexterity,
        constitution,
        intelligence,
        wisdom,
        charisma,
    );
    sheet.level = u8::try_from(class_levels.clamp(1, 20)).unwrap_or(1);
    sheet
}

// ---------------------------------------------------------------------------
// Shared finalization
// ---------------------------------------------------------------------------

/// Clamps an imported sheet to legal ranges and derives its proficiency bonus.
fn validate(mut sheet: CharacterSheet) -> Result<CharacterSheet, ImportError> {
    let name = sheet.name.trim().to_string();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(ImportError::InvalidCharacter(format!(
            "invalid character name: {name:?}"
        )));
    }
    sheet.name = name;
    sheet.level = sheet.level.clamp(1, 20);
    let abilities = &mut sheet.abilities;
    for score in [
        &mut abilities.strength,
        &mut abilities.dexterity,
        &mut abilities.constitution,
        &mut abilities.intelligence,
        &mut abilities.wisdom,
        &mut abilities.charisma,
    ] {
        *score = (*score).clamp(1, 30);
    }
    sheet.ac = sheet.ac.clamp(1, 30);
    sheet.hp_max = sheet.hp_max.max(1);
    let hp_limit = i32::from(sheet.hp_max) + i32::from(sheet.temp_hp);
    sheet.hp_current = sheet.hp_current.clamp(0, hp_limit);
    sheet.exhaustion_level = sheet.exhaustion_level.min(6);
    sheet.proficiency_bonus = proficiency_bonus(sheet.level);
    Ok(sheet)
}

/// SRD proficiency bonus by level: +2 (1-4), +3 (5-8), +4 (9-12), +5 (13-16),
/// +6 (17-20).
#[must_use]
const fn proficiency_bonus(level: u8) -> u8 {
    match level {
        1..=4 => 2,
        5..=8 => 3,
        9..=12 => 4,
        13..=16 => 5,
        _ => 6,
    }
}

/// Reads an integer at a JSON pointer path, if present.
fn json_int(value: &Value, path: &str) -> Option<i64> {
    value.pointer(path).and_then(Value::as_i64)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn campaign() -> CampaignId {
        CampaignId("camp-1".into())
    }

    fn owner() -> UserId {
        UserId(7)
    }

    #[test]
    fn native_sheet_round_trips_and_overrides_tenant_fields() {
        let mut sheet = CharacterSheet::new(
            CharacterId("char-1".into()),
            CampaignId("stolen".into()),
            UserId(999),
            "Торин",
            12,
            16,
        );
        sheet.abilities = AbilityScores::new(16, 12, 14, 10, 12, 8);
        sheet.level = 3;
        let raw = serde_json::to_string(&sheet).expect("native sheet serializes");
        let imported = import_character_json(&raw, campaign(), owner()).expect("native import");
        // Cross-campaign import scopes the ID to the target campaign to prevent PK collisions.
        assert!(imported.id.0.starts_with("import-"));
        assert_eq!(imported.campaign_id, campaign());
        assert_eq!(imported.owner, owner());
        assert_eq!(imported.name, "Торин");
        assert_eq!(imported.level, 3);
        assert_eq!(imported.proficiency_bonus, 2);
        assert_eq!(imported.abilities.strength, 16);
        assert_eq!(imported.hp_current, 12);

        // Same-campaign re-import preserves the existing character id.
        let mut same_camp = sheet;
        same_camp.campaign_id = campaign();
        let raw_same = serde_json::to_string(&same_camp).expect("same campaign serializes");
        let reimported =
            import_character_json(&raw_same, campaign(), owner()).expect("same campaign import");
        assert_eq!(reimported.id, CharacterId("char-1".into()));
    }

    #[test]
    fn foundry_actor_export_imports() {
        let raw = json!({
            "name": "Лира",
            "system": {
                "abilities": {
                    "str": {"value": 8},
                    "dex": {"value": 16},
                    "con": {"value": 12},
                    "int": {"value": 14},
                    "wis": {"value": 12},
                    "cha": {"value": 14}
                },
                "attributes": {
                    "hp": {"value": 9, "max": 9},
                    "ac": {"value": 14}
                },
                "details": {"level": 1}
            },
            "items": []
        })
        .to_string();
        let imported = import_character_json(&raw, campaign(), owner()).expect("foundry import");
        assert_eq!(imported.name, "Лира");
        assert_eq!(imported.abilities.strength, 8);
        assert_eq!(imported.abilities.dexterity, 16);
        assert_eq!(imported.abilities.charisma, 14);
        assert_eq!(imported.hp_current, 9);
        assert_eq!(imported.hp_max, 9);
        assert_eq!(imported.ac, 14);
        assert_eq!(imported.level, 1);
        assert_eq!(imported.proficiency_bonus, 2);
        assert_eq!(imported.campaign_id, campaign());
        assert_eq!(imported.owner, owner());
        assert!(imported.id.0.starts_with("import-"));
    }

    #[test]
    fn foundry_level_falls_back_to_class_items() {
        let raw = json!({
            "name": "Грим",
            "system": {
                "abilities": {
                    "str": {"value": 15},
                    "dex": {"value": 10},
                    "con": {"value": 13},
                    "int": {"value": 8},
                    "wis": {"value": 12},
                    "cha": {"value": 10}
                },
                "attributes": {"hp": {"value": 11, "max": 11}, "ac": {"value": 15}}
            },
            "items": [
                {"type": "class", "system": {"levels": 4}},
                {"type": "class", "system": {"levels": 2}},
                {"type": "feat", "system": {"levels": 9}}
            ]
        })
        .to_string();
        let imported =
            import_character_json(&raw, campaign(), owner()).expect("foundry class-level import");
        assert_eq!(imported.level, 6);
        assert_eq!(imported.proficiency_bonus, 3);
    }

    #[test]
    fn dnd_beyond_character_imports() {
        let raw = json!({
            "name": "Бран",
            "stats": [
                {"id": 1, "score": 14},
                {"id": 2, "score": 10},
                {"id": 3, "score": 14},
                {"id": 4, "score": 10},
                {"id": 5, "score": 16},
                {"id": 6, "score": 12}
            ],
            "classes": [{"level": 2}, {"level": 1}],
            "baseHitPoints": 18
        })
        .to_string();
        let imported = import_character_json(&raw, campaign(), owner()).expect("beyond import");
        assert_eq!(imported.name, "Бран");
        assert_eq!(imported.level, 3);
        assert_eq!(imported.proficiency_bonus, 2);
        assert_eq!(imported.hp_max, 18);
        assert_eq!(imported.hp_current, 18);
        assert_eq!(imported.abilities.strength, 14);
        assert_eq!(imported.abilities.wisdom, 16);
        assert_eq!(imported.ac, 10);
        assert!(imported.id.0.starts_with("import-"));
    }

    #[test]
    fn dnd_beyond_wrapped_in_data_imports() {
        let raw = json!({
            "data": {
                "name": "Элара",
                "stats": [
                    {"id": 1, "score": 8},
                    {"id": 2, "score": 14},
                    {"id": 3, "score": 12},
                    {"id": 4, "score": 16},
                    {"id": 5, "score": 12},
                    {"id": 6, "score": 10}
                ],
                "classes": [{"level": 3}],
                "baseHitPoints": 14
            }
        })
        .to_string();
        let imported =
            import_character_json(&raw, campaign(), owner()).expect("wrapped beyond import");
        assert_eq!(imported.name, "Элара");
        assert_eq!(imported.level, 3);
        assert_eq!(imported.hp_max, 14);
        assert_eq!(imported.hp_current, 14);
        assert_eq!(imported.abilities.intelligence, 16);
        assert_eq!(imported.abilities.dexterity, 14);
    }

    #[test]
    fn oversized_payload_is_rejected() {
        let raw = "x".repeat(MAX_IMPORT_BYTES + 1);
        let err = import_character_json(&raw, campaign(), owner())
            .expect_err("oversized payload must fail");
        assert!(matches!(err, ImportError::PayloadTooLarge));
    }

    #[test]
    fn invalid_json_is_rejected() {
        let err = import_character_json("{oops", campaign(), owner())
            .expect_err("invalid JSON must fail");
        assert!(matches!(err, ImportError::InvalidJson(_)));
    }

    #[test]
    fn unknown_format_is_rejected() {
        let raw = json!({"hello": "world"}).to_string();
        let err =
            import_character_json(&raw, campaign(), owner()).expect_err("unknown format must fail");
        assert!(matches!(err, ImportError::UnsupportedFormat));
    }

    #[test]
    fn empty_name_is_rejected() {
        let raw = json!({
            "data": {
                "name": "   ",
                "stats": [{"id": 1, "score": 10}],
                "classes": [],
                "baseHitPoints": 10
            }
        })
        .to_string();
        let err =
            import_character_json(&raw, campaign(), owner()).expect_err("empty name must fail");
        assert!(matches!(err, ImportError::InvalidCharacter(_)));
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let raw = json!({
            "name": "Макс",
            "system": {
                "abilities": {
                    "str": {"value": 35},
                    "dex": {"value": 0},
                    "con": {"value": 17},
                    "int": {"value": 10},
                    "wis": {"value": 10},
                    "cha": {"value": 10}
                },
                "attributes": {"hp": {"value": 20, "max": 20}, "ac": {"value": 45}},
                "details": {"level": 25}
            },
            "items": []
        })
        .to_string();
        let imported = import_character_json(&raw, campaign(), owner()).expect("clamped import");
        assert_eq!(imported.abilities.strength, 30);
        assert_eq!(imported.abilities.dexterity, 1);
        assert_eq!(imported.ac, 30);
        assert_eq!(imported.level, 20);
        assert_eq!(imported.proficiency_bonus, 6);
    }
}
