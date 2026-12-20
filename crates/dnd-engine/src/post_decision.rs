//! Pure event-driven single primary post selector for Ironscribe (#38).
//!
//! Zero AI calls, zero side effects. Given confirmed public events, campaign state,
//! display history, and available decisions, chooses at most one primary post kind
//! plus audience, deadline mode, required facts, and deferred event reasons.

use serde::{Deserialize, Serialize};

/// Canonical kind of the single primary Telegram post emitted for a turn/event batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryPostKind {
    Finale,
    Threat,
    MandatoryChoice,
    Twist,
    Reward,
    Rest,
    Location,
    Outcome,
    Prologue,
    IntentRefresh,
    PrivateSecret,
    Ignore,
}

impl PrimaryPostKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Finale => "finale",
            Self::Threat => "threat",
            Self::MandatoryChoice => "mandatory_choice",
            Self::Twist => "twist",
            Self::Reward => "reward",
            Self::Rest => "rest",
            Self::Location => "location",
            Self::Outcome => "outcome",
            Self::Prologue => "prologue",
            Self::IntentRefresh => "intent_refresh",
            Self::PrivateSecret => "private_secret",
            Self::Ignore => "ignore",
        }
    }

    /// Whether this post kind is an optional pacing stop subject to the 1-turn gap rule.
    #[must_use]
    pub const fn is_optional_stop(self) -> bool {
        matches!(self, Self::Twist | Self::Reward | Self::Rest)
    }

    /// Whether action buttons may be attached to this post.
    ///
    /// Finale posts NEVER carry action keyboards.
    #[must_use]
    pub const fn allows_action_keyboard(self) -> bool {
        !matches!(
            self,
            Self::Finale | Self::Ignore | Self::PrivateSecret | Self::IntentRefresh | Self::Rest
        )
    }
}

/// Target surface for the chosen post.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostAudience {
    Group,
    EditInPlace,
    PrivateDm,
    None,
}

/// Timer behavior for the window attached to the chosen post.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadlineMode {
    /// Timed active window (urgent threat, action, or mandatory vote).
    Timed,
    /// Open discussion without a countdown (twist, prologue, or paused rest).
    DiscussionNoTimer,
    /// Do not start/reset any window (finale, intent refresh, ignore, secret).
    NoWindow,
}

/// Single confirmed public (or explicitly private-secret) event candidate from the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateEvent {
    /// Stable event source identifier (used for deferred dedupe keys).
    pub source_id: String,
    /// Canonical event kind competing for the primary post slot.
    pub kind: PrimaryPostKind,
    /// Human-readable public fact label (never secret GM notes).
    pub fact: String,
    /// Effect identifier for deferred replay (e.g. `grant_loot`, `scene_twist`, `chapter_rest`).
    #[serde(default)]
    pub effect_key: String,
    /// True when the event is a mandatory consequence that must not be delayed by pacing.
    #[serde(default)]
    pub mandatory: bool,
    /// True when this event carries a clue required before a mandatory choice.
    #[serde(default)]
    pub clue_for_choice: bool,
    /// Optional hero IDs with a concrete hook in this event (for spotlight fairness).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hook_heroes: Vec<String>,
    /// True when this event is a comedic callback continuation.
    #[serde(default)]
    pub is_joke_continuation: bool,
}

/// Recent display/pacing history tracked by the engine for the campaign.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayHistory {
    pub chapter_number: u32,
    pub turn_number: u32,
    /// Turns elapsed since the last optional pacing stop (`Twist`/`Reward`/`Rest`).
    pub turns_since_optional_stop: u32,
    /// Whether an optional twist was already shown in the current chapter.
    pub optional_twist_shown_this_chapter: bool,
    /// True once a joke callback has already been continued on the latest action.
    pub joke_continued_this_action: bool,
    /// True when the previous player input introduced a new in-game action.
    pub has_new_game_action: bool,
    /// Hero IDs ordered from least-recently spotlighted to most-recently spotlighted.
    #[serde(default)]
    pub hero_last_spotlight_turn: Vec<(String, u32)>,
}

/// Full pure input to [`decide_primary_post`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct PostDecisionInput {
    pub is_campaign_finished: bool,
    pub is_paused: bool,
    pub is_prologue: bool,
    pub is_unaddressed_chatter: bool,
    pub has_intent_update_only: bool,
    pub has_pending_private_secret: bool,
    pub missing_rules: bool,
    pub has_available_decisions: bool,
    pub present_hero_ids: Vec<String>,
    pub candidates: Vec<CandidateEvent>,
    pub history: DisplayHistory,
}

/// Explanation for why a candidate event was deferred instead of shown immediately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredReason {
    pub source_id: String,
    pub kind: PrimaryPostKind,
    pub effect_key: String,
    #[serde(default)]
    pub fact: String,
    pub reason: String,
    /// Chapter number in which this deferred event was created.
    pub created_chapter: u32,
    /// Whether this event becomes invalid after leaving `created_chapter` (e.g. stale rest).
    pub expire_on_chapter_change: bool,
}

/// Deterministic output of [`decide_primary_post`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostDecision {
    pub kind: PrimaryPostKind,
    pub audience: PostAudience,
    pub deadline_mode: DeadlineMode,
    /// Ordered mandatory public facts that MUST appear in the primary post.
    #[serde(default)]
    pub required_facts: Vec<String>,
    /// Facts absorbed into the primary post (e.g. new location folded into threat headline).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged_sources: Vec<String>,
    /// Events deferred for subsequent turns/recovery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred: Vec<DeferredReason>,
    /// Present hero chosen as the spotlight hook (if facts exist and multiple qualify).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spotlight_hero_id: Option<String>,
    /// Optional diagnostic note when rules are missing or campaign is paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_note: Option<String>,
    /// Whether action keyboard buttons are permitted on this post.
    pub allows_action_keyboard: bool,
    /// Whether a chapter rest may safely store continuation without healing on its own.
    #[serde(default)]
    pub rest_heals: bool,
}

/// Fixed priority order for competing public post kinds (#38).
/// Lower number wins.
#[must_use]
pub const fn event_priority(kind: PrimaryPostKind) -> u8 {
    match kind {
        PrimaryPostKind::Finale => 0,
        PrimaryPostKind::Threat => 1,
        PrimaryPostKind::MandatoryChoice => 2,
        PrimaryPostKind::Twist => 3,
        PrimaryPostKind::Reward => 4,
        PrimaryPostKind::Rest => 5,
        PrimaryPostKind::Location => 6,
        PrimaryPostKind::Outcome => 7,
        PrimaryPostKind::Prologue => 8,
        PrimaryPostKind::IntentRefresh => 9,
        PrimaryPostKind::PrivateSecret => 10,
        PrimaryPostKind::Ignore => 11,
    }
}

/// Picks the present hero who has waited longest for a spotlight hook among `hook_heroes`.
/// Absent heroes are never required or selected.
#[must_use]
pub fn pick_spotlight_hero(
    present_hero_ids: &[String],
    hook_heroes: &[String],
    history: &DisplayHistory,
) -> Option<String> {
    let candidates: Vec<&String> = if hook_heroes.is_empty() {
        present_hero_ids.iter().collect()
    } else {
        present_hero_ids
            .iter()
            .filter(|id| hook_heroes.contains(id))
            .collect()
    };
    if candidates.is_empty() {
        return None;
    }
    let last_turn = |id: &str| -> u32 {
        history
            .hero_last_spotlight_turn
            .iter()
            .find(|(hid, _)| hid == id)
            .map_or(0, |(_, t)| *t)
    };
    candidates
        .into_iter()
        .min_by(|a, b| last_turn(a).cmp(&last_turn(b)).then_with(|| a.cmp(b)))
        .cloned()
}

/// Returns `true` only when a comedic callback may receive a single continuation on this action.
#[must_use]
pub const fn allow_joke_continuation(history: &DisplayHistory) -> bool {
    history.has_new_game_action && !history.joke_continued_this_action
}

/// Chooses the single primary post for a turn/event batch without invoking AI (#38).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn decide_primary_post(input: &PostDecisionInput) -> PostDecision {
    // 1. Ignore unaddressed group chatter immediately.
    if input.is_unaddressed_chatter {
        return PostDecision {
            kind: PrimaryPostKind::Ignore,
            audience: PostAudience::None,
            deadline_mode: DeadlineMode::NoWindow,
            required_facts: Vec::new(),
            merged_sources: Vec::new(),
            deferred: Vec::new(),
            spotlight_hero_id: None,
            system_note: None,
            allows_action_keyboard: false,
            rest_heals: false,
        };
    }

    // 2. Private secret channel is isolated from group posts.
    if input.has_pending_private_secret
        && !input.is_campaign_finished
        && input.candidates.is_empty()
        && !input.is_prologue
    {
        return PostDecision {
            kind: PrimaryPostKind::PrivateSecret,
            audience: PostAudience::PrivateDm,
            deadline_mode: DeadlineMode::NoWindow,
            required_facts: Vec::new(),
            merged_sources: Vec::new(),
            deferred: Vec::new(),
            spotlight_hero_id: None,
            system_note: None,
            allows_action_keyboard: false,
            rest_heals: false,
        };
    }

    // 3. Explicit finale beats everything and strips all action keyboards.
    if input.is_campaign_finished
        || input
            .candidates
            .iter()
            .any(|c| c.kind == PrimaryPostKind::Finale)
    {
        let required_facts = input
            .candidates
            .iter()
            .filter(|c| c.kind == PrimaryPostKind::Finale || c.kind == PrimaryPostKind::Outcome)
            .map(|c| c.fact.clone())
            .collect();
        return PostDecision {
            kind: PrimaryPostKind::Finale,
            audience: PostAudience::Group,
            deadline_mode: DeadlineMode::NoWindow,
            required_facts,
            merged_sources: Vec::new(),
            deferred: Vec::new(),
            spotlight_hero_id: None,
            system_note: None,
            allows_action_keyboard: false,
            rest_heals: false,
        };
    }

    // 4. Prologue is handled distinctly with no active countdown.
    if input.is_prologue {
        let required_facts = input.candidates.iter().map(|c| c.fact.clone()).collect();
        return PostDecision {
            kind: PrimaryPostKind::Prologue,
            audience: PostAudience::Group,
            deadline_mode: DeadlineMode::DiscussionNoTimer,
            required_facts,
            merged_sources: Vec::new(),
            deferred: Vec::new(),
            spotlight_hero_id: pick_spotlight_hero(&input.present_hero_ids, &[], &input.history),
            system_note: None,
            allows_action_keyboard: input.has_available_decisions,
            rest_heals: false,
        };
    }

    // 5. Missing rules stop active conflict safely with no action keyboard.
    if input.missing_rules {
        let mut deferred = Vec::new();
        for c in &input.candidates {
            if !c.mandatory {
                deferred.push(DeferredReason {
                    source_id: c.source_id.clone(),
                    kind: c.kind,
                    effect_key: c.effect_key.clone(),
                    fact: c.fact.clone(),
                    reason: "missing_rules".to_string(),
                    created_chapter: input.history.chapter_number,
                    expire_on_chapter_change: matches!(
                        c.kind,
                        PrimaryPostKind::Rest | PrimaryPostKind::Twist
                    ),
                });
            }
        }
        return PostDecision {
            kind: PrimaryPostKind::Rest,
            audience: PostAudience::Group,
            deadline_mode: DeadlineMode::DiscussionNoTimer,
            required_facts: input
                .candidates
                .iter()
                .filter(|c| c.mandatory)
                .map(|c| c.fact.clone())
                .collect(),
            merged_sources: Vec::new(),
            deferred,
            spotlight_hero_id: None,
            system_note: Some(
                "Правила сцены не найдены. Конфликт остановлен до восстановления.".to_string(),
            ),
            allows_action_keyboard: false,
            rest_heals: false,
        };
    }

    // 6. Updating intents refreshes the current card in place instead of spamming a new post.
    if input.has_intent_update_only && input.candidates.is_empty() {
        return PostDecision {
            kind: PrimaryPostKind::IntentRefresh,
            audience: PostAudience::EditInPlace,
            deadline_mode: DeadlineMode::NoWindow,
            required_facts: Vec::new(),
            merged_sources: Vec::new(),
            deferred: Vec::new(),
            spotlight_hero_id: None,
            system_note: None,
            allows_action_keyboard: false,
            rest_heals: false,
        };
    }

    // 7. Group pause always produces a no-timer Rest checkpoint without healing or buttons.
    if input.is_paused {
        let mut required_facts = Vec::new();
        let mut deferred = Vec::new();
        for c in &input.candidates {
            if c.mandatory {
                required_facts.push(c.fact.clone());
            } else {
                deferred.push(DeferredReason {
                    source_id: c.source_id.clone(),
                    kind: c.kind,
                    effect_key: c.effect_key.clone(),
                    fact: c.fact.clone(),
                    reason: "party_paused".to_string(),
                    created_chapter: input.history.chapter_number,
                    expire_on_chapter_change: matches!(
                        c.kind,
                        PrimaryPostKind::Rest | PrimaryPostKind::Twist
                    ),
                });
            }
        }
        return PostDecision {
            kind: PrimaryPostKind::Rest,
            audience: PostAudience::Group,
            deadline_mode: DeadlineMode::DiscussionNoTimer,
            required_facts,
            merged_sources: Vec::new(),
            deferred,
            spotlight_hero_id: None,
            system_note: Some("Пауза отряда. Цель и продолжение сохранены.".to_string()),
            allows_action_keyboard: false,
            rest_heals: false,
        };
    }

    // 8. Filter joke continuations and optional pacing stops (exempting clues for a mandatory choice).
    let has_mandatory_choice = input
        .candidates
        .iter()
        .any(|c| c.kind == PrimaryPostKind::MandatoryChoice);
    let mut deferred = Vec::new();
    let mut eligible: Vec<&CandidateEvent> = Vec::new();
    let mut kept_joke_in_batch = false;
    for c in &input.candidates {
        let keep_as_clue = has_mandatory_choice && c.clue_for_choice;
        if c.is_joke_continuation
            && (!allow_joke_continuation(&input.history) || kept_joke_in_batch)
        {
            // Drop stale/duplicate jokes rather than replaying them out of context later.
            continue;
        }
        // Optional twist limited to one per chapter.
        if c.kind == PrimaryPostKind::Twist
            && !c.mandatory
            && !keep_as_clue
            && input.history.optional_twist_shown_this_chapter
        {
            deferred.push(DeferredReason {
                source_id: c.source_id.clone(),
                kind: c.kind,
                effect_key: c.effect_key.clone(),
                fact: c.fact.clone(),
                reason: "twist_chapter_limit".to_string(),
                created_chapter: input.history.chapter_number,
                expire_on_chapter_change: true,
            });
            continue;
        }
        // Optional stops require at least one played turn between them.
        if c.kind.is_optional_stop()
            && !c.mandatory
            && !keep_as_clue
            && input.history.turns_since_optional_stop < 1
        {
            deferred.push(DeferredReason {
                source_id: c.source_id.clone(),
                kind: c.kind,
                effect_key: c.effect_key.clone(),
                fact: c.fact.clone(),
                reason: "optional_stop_pacing_gap".to_string(),
                created_chapter: input.history.chapter_number,
                expire_on_chapter_change: matches!(
                    c.kind,
                    PrimaryPostKind::Rest | PrimaryPostKind::Twist
                ),
            });
            continue;
        }
        if c.is_joke_continuation {
            kept_joke_in_batch = true;
        }
        eligible.push(c);
    }

    if eligible.is_empty() {
        return PostDecision {
            kind: PrimaryPostKind::Ignore,
            audience: PostAudience::None,
            deadline_mode: DeadlineMode::NoWindow,
            required_facts: Vec::new(),
            merged_sources: Vec::new(),
            deferred,
            spotlight_hero_id: None,
            system_note: None,
            allows_action_keyboard: false,
            rest_heals: false,
        };
    }

    // 9. Sort eligible events by the fixed priority matrix (#38).
    eligible.sort_by_key(|c| event_priority(c.kind));
    let winner = eligible[0];
    let mut required_facts = vec![winner.fact.clone()];
    let mut merged_sources = Vec::new();
    let mut hook_heroes: Vec<String> = winner.hook_heroes.clone();
    let mut kept_optional_twist = winner.kind == PrimaryPostKind::Twist && !winner.mandatory;

    // Clue prerequisites for a mandatory choice must be included BEFORE the choice prompt.
    if winner.kind == PrimaryPostKind::MandatoryChoice {
        let mut clue_facts = Vec::new();
        for c in &eligible[1..] {
            if c.clue_for_choice {
                clue_facts.push(c.fact.clone());
                merged_sources.push(c.source_id.clone());
            }
        }
        if !clue_facts.is_empty() {
            clue_facts.append(&mut required_facts);
            required_facts = clue_facts;
        }
    }

    // Combine matching events according to #38 rules:
    // - New Location folds into the winning post so scene transitions are never dropped.
    // - Outcome and already-opened MandatoryChoice facts stay with the winner.
    // - Extra optional Twists in the same batch are deferred to enforce 1 twist per chapter.
    // - Reward/Rest/Twist competing behind a higher-priority post are deferred durably.
    for c in &eligible[1..] {
        if winner.kind == PrimaryPostKind::MandatoryChoice && c.clue_for_choice {
            continue;
        }
        if c.kind == PrimaryPostKind::Twist && !c.mandatory && kept_optional_twist {
            deferred.push(DeferredReason {
                source_id: c.source_id.clone(),
                kind: c.kind,
                effect_key: c.effect_key.clone(),
                fact: c.fact.clone(),
                reason: "twist_chapter_limit".to_string(),
                created_chapter: input.history.chapter_number,
                expire_on_chapter_change: true,
            });
            continue;
        }
        if c.kind == PrimaryPostKind::Location && winner.kind != PrimaryPostKind::Location {
            required_facts.insert(0, c.fact.clone());
            merged_sources.push(c.source_id.clone());
            hook_heroes.extend(c.hook_heroes.iter().cloned());
        } else if (c.kind == PrimaryPostKind::Outcome && winner.kind != PrimaryPostKind::Outcome)
            || c.mandatory
        {
            required_facts.push(c.fact.clone());
            merged_sources.push(c.source_id.clone());
            hook_heroes.extend(c.hook_heroes.iter().cloned());
        } else if c.kind == winner.kind {
            if c.kind == PrimaryPostKind::Twist && !c.mandatory {
                kept_optional_twist = true;
            }
            required_facts.push(c.fact.clone());
            merged_sources.push(c.source_id.clone());
            hook_heroes.extend(c.hook_heroes.iter().cloned());
        } else {
            deferred.push(DeferredReason {
                source_id: c.source_id.clone(),
                kind: c.kind,
                effect_key: c.effect_key.clone(),
                fact: c.fact.clone(),
                reason: format!("deferred_behind_{}", winner.kind.as_str()),
                created_chapter: input.history.chapter_number,
                expire_on_chapter_change: matches!(
                    c.kind,
                    PrimaryPostKind::Rest | PrimaryPostKind::Twist
                ),
            });
        }
    }

    let deadline_mode = match winner.kind {
        PrimaryPostKind::Twist | PrimaryPostKind::Rest | PrimaryPostKind::Prologue => {
            DeadlineMode::DiscussionNoTimer
        }
        PrimaryPostKind::Finale
        | PrimaryPostKind::IntentRefresh
        | PrimaryPostKind::PrivateSecret
        | PrimaryPostKind::Ignore => DeadlineMode::NoWindow,
        PrimaryPostKind::Threat
        | PrimaryPostKind::MandatoryChoice
        | PrimaryPostKind::Reward
        | PrimaryPostKind::Location
        | PrimaryPostKind::Outcome => {
            if input.has_available_decisions {
                DeadlineMode::Timed
            } else {
                DeadlineMode::NoWindow
            }
        }
    };

    let allows_action_keyboard =
        winner.kind.allows_action_keyboard() && input.has_available_decisions;

    PostDecision {
        kind: winner.kind,
        audience: PostAudience::Group,
        deadline_mode,
        required_facts,
        merged_sources,
        deferred,
        spotlight_hero_id: pick_spotlight_hero(
            &input.present_hero_ids,
            &hook_heroes,
            &input.history,
        ),
        system_note: None,
        allows_action_keyboard,
        rest_heals: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: &str, kind: PrimaryPostKind, fact: &str) -> CandidateEvent {
        CandidateEvent {
            source_id: id.to_string(),
            kind,
            fact: fact.to_string(),
            effect_key: kind.as_str().to_string(),
            mandatory: matches!(
                kind,
                PrimaryPostKind::Threat
                    | PrimaryPostKind::MandatoryChoice
                    | PrimaryPostKind::Finale
            ),
            clue_for_choice: false,
            hook_heroes: Vec::new(),
            is_joke_continuation: false,
        }
    }

    fn base_input(candidates: Vec<CandidateEvent>) -> PostDecisionInput {
        PostDecisionInput {
            is_campaign_finished: false,
            is_paused: false,
            is_prologue: false,
            is_unaddressed_chatter: false,
            has_intent_update_only: false,
            has_pending_private_secret: false,
            missing_rules: false,
            has_available_decisions: true,
            present_hero_ids: vec!["h1".into(), "h2".into(), "h3".into()],
            candidates,
            history: DisplayHistory {
                chapter_number: 1,
                turn_number: 3,
                turns_since_optional_stop: 2,
                optional_twist_shown_this_chapter: false,
                joke_continued_this_action: false,
                has_new_game_action: true,
                hero_last_spotlight_turn: vec![
                    ("h1".into(), 3),
                    ("h2".into(), 1),
                    ("h3".into(), 2),
                ],
            },
        }
    }

    #[test]
    fn priority_matrix_merges_location_into_threat_and_defers_reward() {
        let decision = decide_primary_post(&base_input(vec![
            ev(
                "loc-bridge",
                PrimaryPostKind::Location,
                "Старый мост в тумане",
            ),
            ev("rew-stash", PrimaryPostKind::Reward, "Склад за аркой"),
            ev(
                "thr-bridge",
                PrimaryPostKind::Threat,
                "Канат рвется под ногами",
            ),
        ]));
        assert_eq!(decision.kind, PrimaryPostKind::Threat);
        assert_eq!(decision.deadline_mode, DeadlineMode::Timed);
        assert_eq!(decision.required_facts[0], "Старый мост в тумане");
        assert_eq!(decision.required_facts[1], "Канат рвется под ногами");
        assert_eq!(decision.merged_sources, vec!["loc-bridge"]);
        assert_eq!(decision.deferred.len(), 1);
        assert_eq!(decision.deferred[0].source_id, "rew-stash");
        assert_eq!(decision.deferred[0].kind, PrimaryPostKind::Reward);

        // Finale always wins and forbids action keyboards.
        let mut finale_input = base_input(vec![
            ev("thr-1", PrimaryPostKind::Threat, "Босс атакует"),
            ev("fin-1", PrimaryPostKind::Finale, "Почтмейстер свободен"),
        ]);
        finale_input.has_available_decisions = true;
        let fin = decide_primary_post(&finale_input);
        assert_eq!(fin.kind, PrimaryPostKind::Finale);
        assert_eq!(fin.deadline_mode, DeadlineMode::NoWindow);
        assert!(!fin.allows_action_keyboard);
    }

    #[test]
    fn clue_precedes_mandatory_choice_and_optional_stops_respect_pacing() {
        let mut clue = ev("clue-seal", PrimaryPostKind::Location, "Печать подделана");
        clue.clue_for_choice = true;
        let decision = decide_primary_post(&base_input(vec![
            ev(
                "choice-gate",
                PrimaryPostKind::MandatoryChoice,
                "Сдать или отпустить",
            ),
            clue,
        ]));
        assert_eq!(decision.kind, PrimaryPostKind::MandatoryChoice);
        assert_eq!(decision.required_facts[0], "Печать подделана");
        assert_eq!(decision.required_facts[1], "Сдать или отпустить");

        // Optional twist is blocked if already shown this chapter.
        let mut second_twist = base_input(vec![
            ev("tw-2", PrimaryPostKind::Twist, "Письмо из завтра"),
            ev("out-1", PrimaryPostKind::Outcome, "Дверь открылась"),
        ]);
        second_twist.history.optional_twist_shown_this_chapter = true;
        let tw_dec = decide_primary_post(&second_twist);
        assert_eq!(tw_dec.kind, PrimaryPostKind::Outcome);
        assert_eq!(tw_dec.deferred.len(), 1);
        assert_eq!(tw_dec.deferred[0].reason, "twist_chapter_limit");

        // Optional rest without a played turn gap is deferred.
        let mut crowded = base_input(vec![
            ev("rst-1", PrimaryPostKind::Rest, "Короткий привал"),
            ev("out-2", PrimaryPostKind::Outcome, "Страж ушел"),
        ]);
        crowded.history.turns_since_optional_stop = 0;
        let rst_dec = decide_primary_post(&crowded);
        assert_eq!(rst_dec.kind, PrimaryPostKind::Outcome);
        assert_eq!(rst_dec.deferred[0].reason, "optional_stop_pacing_gap");
        assert!(rst_dec.deferred[0].expire_on_chapter_change);
    }

    #[test]
    fn special_channels_spotlight_fairness_and_joke_guard() {
        let mut chatter = base_input(vec![]);
        chatter.is_unaddressed_chatter = true;
        assert_eq!(decide_primary_post(&chatter).kind, PrimaryPostKind::Ignore);

        let mut secret = base_input(vec![]);
        secret.has_pending_private_secret = true;
        let sec_dec = decide_primary_post(&secret);
        assert_eq!(sec_dec.kind, PrimaryPostKind::PrivateSecret);
        assert_eq!(sec_dec.audience, PostAudience::PrivateDm);

        let mut refresh = base_input(vec![]);
        refresh.has_intent_update_only = true;
        let ref_dec = decide_primary_post(&refresh);
        assert_eq!(ref_dec.kind, PrimaryPostKind::IntentRefresh);
        assert_eq!(ref_dec.audience, PostAudience::EditInPlace);

        let mut missing = base_input(vec![ev("thr-1", PrimaryPostKind::Threat, "Засада")]);
        missing.missing_rules = true;
        let miss_dec = decide_primary_post(&missing);
        assert_eq!(miss_dec.kind, PrimaryPostKind::Rest);
        assert!(!miss_dec.allows_action_keyboard);
        assert!(!miss_dec.rest_heals);
        assert!(miss_dec.system_note.is_some());

        // Spotlight picks h2 (last spotlighted turn 1 < h3=2 < h1=3), ignoring absent h4.
        let mut hook = ev("out-1", PrimaryPostKind::Outcome, "Найден ключ");
        hook.hook_heroes = vec!["h4".into(), "h3".into(), "h2".into()];
        let out_dec = decide_primary_post(&base_input(vec![hook]));
        assert_eq!(out_dec.spotlight_hero_id.as_deref(), Some("h2"));

        // Joke continuation is dropped when no new game action occurred.
        let mut joke = ev("jk-1", PrimaryPostKind::Outcome, "Гусь снова гогочет");
        joke.is_joke_continuation = true;
        let mut no_action = base_input(vec![joke]);
        no_action.history.has_new_game_action = false;
        let jk_dec = decide_primary_post(&no_action);
        assert_eq!(jk_dec.kind, PrimaryPostKind::Ignore);
        assert_eq!(jk_dec.deferred, Vec::new());

        // Paused party with mandatory event keeps DiscussionNoTimer and zero buttons.
        let mut paused_threat = base_input(vec![ev("thr-2", PrimaryPostKind::Threat, "Обвал")]);
        paused_threat.is_paused = true;
        let pt_dec = decide_primary_post(&paused_threat);
        assert_eq!(pt_dec.kind, PrimaryPostKind::Rest);
        assert_eq!(pt_dec.deadline_mode, DeadlineMode::DiscussionNoTimer);
        assert!(!pt_dec.allows_action_keyboard);
        assert_eq!(pt_dec.required_facts, vec!["Обвал"]);

        // Two optional twists in the same batch defer the second twist.
        let two_twists = decide_primary_post(&base_input(vec![
            ev("tw-a", PrimaryPostKind::Twist, "Письмо"),
            ev("tw-b", PrimaryPostKind::Twist, "Тень"),
        ]));
        assert_eq!(two_twists.kind, PrimaryPostKind::Twist);
        assert_eq!(two_twists.required_facts, vec!["Письмо"]);
        assert_eq!(two_twists.deferred.len(), 1);
        assert_eq!(two_twists.deferred[0].reason, "twist_chapter_limit");
    }
}
