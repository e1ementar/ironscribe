//! Scenario graphs: scene nodes with edges, a front clock, and structural
//! validation (start/finale counts, edge targets, finale reachability).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SceneId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneEdge {
    pub to: SceneId,
    pub label: String,
    pub requires_vote: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneNode {
    pub id: SceneId,
    pub title: String,
    pub is_start: bool,
    pub is_finale: bool,
    pub required: bool,
    /// The observable opening shown to players when they enter this scene.
    #[serde(default)]
    pub player_intro: String,
    pub prompt_seed: String,
    pub clues: Vec<String>,
    pub edges: Vec<SceneEdge>,
    pub no_vote_world_event: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontClock {
    pub name: String,
    pub current: u8,
    pub max: u8,
    pub escalation_steps: Vec<String>,
}

impl FrontClock {
    pub fn tick(&mut self) -> Option<&str> {
        if self.current >= self.max {
            return None;
        }
        self.current = self.current.saturating_add(1);
        let idx = usize::from(self.current - 1);
        self.escalation_steps.get(idx).map(String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScenarioError {
    #[error("expected exactly one start scene, found none")]
    NoStart,
    #[error("expected exactly one start scene, found {count}")]
    MultipleStarts { count: usize },
    #[error("expected at least one finale scene")]
    NoFinale,
    #[error("scene {from} has an edge to unknown scene {to}")]
    UnknownEdgeTarget { from: String, to: String },
    #[error("scene {scene} cannot reach any finale")]
    NoPathToFinale { scene: String },
    #[error("scenario id is empty")]
    EmptyId,
    #[error("scenario title is empty")]
    EmptyTitle,
    #[error("scenario version must be >= 1")]
    InvalidVersion,
    #[error("scenario must have at least 3 scenes, found {count}")]
    TooFewScenes { count: usize },
    #[error("front clock must have name and max >= 2")]
    InvalidClock,
    #[error("scene {scene} has empty player_intro")]
    EmptyPlayerIntro { scene: String },
    #[error("scene {scene} has empty prompt_seed")]
    EmptyPromptSeed { scene: String },
    #[error("scene {scene} cannot be both start and finale")]
    StartIsFinale { scene: String },
    #[error("scene {scene} is unreachable from start")]
    UnreachableFromStart { scene: String },
    #[error("scene {scene} has invalid id format")]
    InvalidSceneId { scene: String },
    #[error("scene {scene} mixes vote and non-vote edges")]
    MixedVoteEdges { scene: String },
    #[error("vote scene {scene} must have at least 2 distinct targets and labels")]
    InvalidVoteFork { scene: String },
    #[error("scenario must have at least one vote fork scene")]
    MissingVoteFork,
    #[error("front clock escalation_steps length must equal max")]
    ClockStepsMismatch,
    #[error("field {field} exceeds max length")]
    FieldTooLong { field: String },
}

const fn default_scenario_version() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenarioPregen {
    /// Archetype key: `"fighter"`, `"rogue"`, `"cleric"`, or `"wizard"`.
    pub archetype: String,
    /// Character name fitting the scenario setting.
    pub name: String,
    /// Optional short role label fitting the setting (e.g. "штурман-абордажник").
    #[serde(default)]
    pub role_label: String,
    /// Thematic starting equipment items.
    #[serde(default)]
    pub gear: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenarioConcept {
    #[serde(default)]
    pub setting: String,
    #[serde(default)]
    pub atmosphere: String,
    #[serde(default)]
    pub conflict: String,
    #[serde(default)]
    pub antagonist: String,
    #[serde(default)]
    pub tone: String,
    /// Positive sensory cues guiding DM narration for this world.
    #[serde(default)]
    pub palette: Vec<String>,
    /// Axis tags chosen by the seed deck for draw-without-replacement across chat history.
    #[serde(default)]
    pub seed_tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenarioGraph {
    pub id: String,
    #[serde(default = "default_scenario_version")]
    pub version: u32,
    pub title: String,
    pub max_windows: u16,
    pub front: FrontClock,
    pub scenes: BTreeMap<SceneId, SceneNode>,
    #[serde(default)]
    pub pregens: Vec<ScenarioPregen>,
    #[serde(default)]
    pub concept: Option<ScenarioConcept>,
}

impl ScenarioGraph {
    pub fn validate(&self) -> Result<(), Vec<ScenarioError>> {
        let mut errors = Vec::new();

        let start_count = self.scenes.values().filter(|node| node.is_start).count();
        match start_count {
            0 => errors.push(ScenarioError::NoStart),
            1 => {}
            count => errors.push(ScenarioError::MultipleStarts { count }),
        }

        if !self.scenes.values().any(|node| node.is_finale) {
            errors.push(ScenarioError::NoFinale);
        }

        for node in self.scenes.values() {
            for edge in &node.edges {
                if !self.scenes.contains_key(&edge.to) {
                    errors.push(ScenarioError::UnknownEdgeTarget {
                        from: node.id.0.clone(),
                        to: edge.to.0.clone(),
                    });
                }
            }
        }

        let mut reverse: BTreeMap<&SceneId, Vec<&SceneId>> = BTreeMap::new();
        for (source_id, node) in &self.scenes {
            for edge in &node.edges {
                if self.scenes.contains_key(&edge.to) {
                    reverse.entry(&edge.to).or_default().push(source_id);
                }
            }
        }

        let mut reached: BTreeSet<&SceneId> = BTreeSet::new();
        let mut stack: Vec<&SceneId> = Vec::new();
        for node in self.scenes.values() {
            if node.is_finale && reached.insert(&node.id) {
                stack.push(&node.id);
            }
        }
        while let Some(current) = stack.pop() {
            let preds: &[&SceneId] = reverse.get(current).map_or(&[], Vec::as_slice);
            for &pred in preds {
                if reached.insert(pred) {
                    stack.push(pred);
                }
            }
        }

        for node in self.scenes.values() {
            if !reached.contains(&node.id) {
                errors.push(ScenarioError::NoPathToFinale {
                    scene: node.id.0.clone(),
                });
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// Strict validation for dynamically generated one-shot scenarios.
    #[allow(clippy::too_many_lines)]
    pub fn validate_generated(&self) -> Result<(), Vec<ScenarioError>> {
        let mut errors = match self.validate() {
            Ok(()) => Vec::new(),
            Err(errs) => errs,
        };
        if self.id.trim().is_empty() {
            errors.push(ScenarioError::EmptyId);
        }
        if self.version == 0 {
            errors.push(ScenarioError::InvalidVersion);
        }
        if self.title.trim().is_empty() {
            errors.push(ScenarioError::EmptyTitle);
        }
        if self.scenes.len() < 3 {
            errors.push(ScenarioError::TooFewScenes {
                count: self.scenes.len(),
            });
        }
        if self.front.name.trim().is_empty() || self.front.max < 2 {
            errors.push(ScenarioError::InvalidClock);
        }
        if self.front.escalation_steps.len() != usize::from(self.front.max) {
            errors.push(ScenarioError::ClockStepsMismatch);
        }
        if self.title.chars().count() > 80 {
            errors.push(ScenarioError::FieldTooLong {
                field: "title".into(),
            });
        }

        let mut vote_forks = 0_usize;
        for node in self.scenes.values() {
            let sid = &node.id.0;
            let valid_id = !sid.is_empty()
                && sid.len() <= 32
                && !sid.starts_with('-')
                && !sid.ends_with('-')
                && sid
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !valid_id {
                errors.push(ScenarioError::InvalidSceneId { scene: sid.clone() });
            }
            if node.is_start && node.is_finale {
                errors.push(ScenarioError::StartIsFinale { scene: sid.clone() });
            }
            if node.title.chars().count() > 80 {
                errors.push(ScenarioError::FieldTooLong {
                    field: format!("{sid}.title"),
                });
            }
            if node.player_intro.trim().is_empty() {
                errors.push(ScenarioError::EmptyPlayerIntro { scene: sid.clone() });
            } else if node.player_intro.chars().count() > 800 {
                errors.push(ScenarioError::FieldTooLong {
                    field: format!("{sid}.player_intro"),
                });
            }
            if node.prompt_seed.trim().is_empty() {
                errors.push(ScenarioError::EmptyPromptSeed { scene: sid.clone() });
            } else if node.prompt_seed.chars().count() > 2000 {
                errors.push(ScenarioError::FieldTooLong {
                    field: format!("{sid}.prompt_seed"),
                });
            }
            if node.clues.len() > 8 || node.clues.iter().any(|c| c.chars().count() > 200) {
                errors.push(ScenarioError::FieldTooLong {
                    field: format!("{sid}.clues"),
                });
            }
            let vote_edges = node.edges.iter().filter(|e| e.requires_vote).count();
            if vote_edges > 0 && vote_edges < node.edges.len() {
                errors.push(ScenarioError::MixedVoteEdges { scene: sid.clone() });
            } else if vote_edges > 0 {
                let unique_targets: BTreeSet<&str> =
                    node.edges.iter().map(|e| e.to.0.as_str()).collect();
                let unique_labels: BTreeSet<&str> =
                    node.edges.iter().map(|e| e.label.trim()).collect();
                if node.edges.len() < 2
                    || unique_targets.len() != node.edges.len()
                    || unique_labels.len() != node.edges.len()
                {
                    errors.push(ScenarioError::InvalidVoteFork { scene: sid.clone() });
                } else {
                    vote_forks += 1;
                }
            }
        }
        if vote_forks == 0 {
            errors.push(ScenarioError::MissingVoteFork);
        }

        // Verify all scenes are reachable forward from start.
        if let Some(start) = self.scenes.values().find(|n| n.is_start) {
            let mut visited: BTreeSet<&SceneId> = BTreeSet::new();
            let mut stack = vec![&start.id];
            visited.insert(&start.id);
            while let Some(cur) = stack.pop() {
                if let Some(node) = self.scenes.get(cur) {
                    for edge in &node.edges {
                        if self.scenes.contains_key(&edge.to) && visited.insert(&edge.to) {
                            stack.push(&edge.to);
                        }
                    }
                }
            }
            for node in self.scenes.values() {
                if !visited.contains(&node.id) {
                    errors.push(ScenarioError::UnreachableFromStart {
                        scene: node.id.0.clone(),
                    });
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// Five-scene starter one-shot with guaranteed finale reachability and a front clock.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn starter_oneshot_ashen_dawn() -> ScenarioGraph {
    let tavern = SceneId("tavern".into());
    let west_arch = SceneId("west-arch".into());
    let ambush = SceneId("ambush".into());
    let negotiation = SceneId("negotiation".into());
    let finale = SceneId("finale".into());

    let mut scenes = BTreeMap::new();
    scenes.insert(
        tavern.clone(),
        SceneNode {
            id: tavern.clone(),
            title: "Таверна «Сломанное весло»: вход".into(),
            is_start: true,
            is_finale: false,
            required: true,
            player_intro: "За окном ливень. У камина спорят о пропавших учениках гильдии.".into(),
            prompt_seed: "Ливень накрывает портовый квартал: герои заходят в таверну, где у камина обсуждают пропавших учеников гильдии.".into(),
            clues: vec![
                "У слуги татуировка ворона с седьмым пером".into(),
                "Заказчик платит золотом с печатью «Пепельного рассвета»".into(),
            ],
            edges: vec![SceneEdge {
                to: west_arch.clone(),
                label: "Выйти к западной арке".into(),
                requires_vote: false,
            }],
            no_vote_world_event: Some("Пока герои спорят, трактирщик гасит свечи и закрывает зал.".into()),
        },
    );
    scenes.insert(
        west_arch.clone(),
        SceneNode {
            id: west_arch.clone(),
            title: "Западная арка: развилка".into(),
            is_start: false,
            is_finale: false,
            required: true,
            player_intro: "Под западной аркой развилка. Слева тёмный ход, справа мост.".into(),
            prompt_seed: "Западная арка уводит в два места: темный ход под стеной и мост к стражникам банды «Ржавых ключей».".into(),
            clues: vec![
                "У моста дежурит дозорный из банды «Ржавых ключей»".into(),
                "Из темного хода тянет сыростью и гарью".into(),
            ],
            edges: vec![
                SceneEdge {
                    to: ambush.clone(),
                    label: "Свернуть в темный ход".into(),
                    requires_vote: true,
                },
                SceneEdge {
                    to: negotiation.clone(),
                    label: "Выйти к дозорному у моста".into(),
                    requires_vote: true,
                },
            ],
            no_vote_world_event: Some("Пока группа медлит на развилке, патруль «Ржавых ключей» выходит первым.".into()),
        },
    );
    scenes.insert(
        ambush.clone(),
        SceneNode {
            id: ambush.clone(),
            title: "Засада в нише".into(),
            is_start: false,
            is_finale: false,
            required: false,
            player_intro: "Ход под стеной сужается. Впереди виднеется ниша.".into(),
            prompt_seed: "В нише под стеной героев поджидают трое бандитов с веревками и крючьями."
                .into(),
            clues: vec![
                "У лидера на руке шрам в виде ключа".into(),
                "У одной из бандиток служебный жетон городской стражи".into(),
            ],
            edges: vec![SceneEdge {
                to: finale.clone(),
                label: "Пробиться к чердаку «Кривого ключа»".into(),
                requires_vote: false,
            }],
            no_vote_world_event: Some("Бандиты переходят в атаку, если партия медлит.".into()),
        },
    );
    scenes.insert(
        negotiation.clone(),
        SceneNode {
            id: negotiation.clone(),
            title: "Переговоры у моста".into(),
            is_start: false,
            is_finale: false,
            required: false,
            player_intro: "У моста стоит дозорный. Он поворачивается к вам.".into(),
            prompt_seed: "Дозорный «Ржавых ключей» предлагает проводника к чердаку в обмен на услугу.".into(),
            clues: vec![
                "Проводник боится того, что происходит на чердаке".into(),
                "Его жетон совпадает с печатью городской стражи".into(),
            ],
            edges: vec![SceneEdge {
                to: finale.clone(),
                label: "Идти с проводником к чердаку".into(),
                requires_vote: false,
            }],
            no_vote_world_event: Some("Проводник уходит, если решение затягивается.".into()),
        },
    );
    scenes.insert(
        finale.clone(),
        SceneNode {
            id: finale,
            title: "Финал: чердак «Кривого ключа»".into(),
            is_start: false,
            is_finale: true,
            required: true,
            player_intro: "На чердаке сквозь щели в крыше пробивается свет.".into(),
            prompt_seed: "На чердаке стоит алтарь «Пепельного рассвета», а пропавшие ученики заперты в меловом круге.".into(),
            clues: vec![
                "Печать на алтаре совпадает с татуировкой слуги".into(),
                "Из-за двери слышен скандированный гимн".into(),
            ],
            edges: vec![],
            no_vote_world_event: Some("Если партия медлит, культ завершает ритуал.".into()),
        },
    );

    ScenarioGraph {
        id: "ashen-dawn".into(),
        version: 1,
        title: "Тень «Пепельного рассвета» (стартовый ваншот)".into(),
        max_windows: 12,
        front: FrontClock {
            name: "Часы ритуала".into(),
            current: 0,
            max: 4,
            escalation_steps: vec![
                "Банды открыто перекрывают западные переулки".into(),
                "Ночные патрули усиливают охрану у моста".into(),
                "На чердаке загораются сигнальные фонари ритуала".into(),
                "Культ «Пепельного рассвета» начинает финальную фазу".into(),
            ],
        },
        scenes,
        pregens: Vec::new(),
        concept: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, is_start: bool, is_finale: bool, edges: Vec<(&str, bool)>) -> SceneNode {
        SceneNode {
            id: SceneId(id.into()),
            title: id.to_string(),
            is_start,
            is_finale,
            required: true,
            player_intro: format!("intro {id}"),
            prompt_seed: format!("seed {id}"),
            clues: vec![],
            edges: edges
                .into_iter()
                .map(|(to, vote)| SceneEdge {
                    to: SceneId(to.into()),
                    label: "edge".into(),
                    requires_vote: vote,
                })
                .collect(),
            no_vote_world_event: None,
        }
    }

    fn graph(scenes: Vec<SceneNode>) -> ScenarioGraph {
        ScenarioGraph {
            id: "test".into(),
            version: 1,
            title: "test".into(),
            max_windows: 4,
            front: FrontClock {
                name: "t".into(),
                current: 0,
                max: 3,
                escalation_steps: vec!["a".into(), "b".into(), "c".into()],
            },
            scenes: scenes
                .into_iter()
                .map(|node| (node.id.clone(), node))
                .collect(),
            pregens: Vec::new(),
            concept: None,
        }
    }

    #[test]
    fn starter_oneshot_is_valid() {
        let mut game = starter_oneshot_ashen_dawn();
        assert_eq!(game.scenes.len(), 5);
        assert!(game.validate().is_ok());
        assert_eq!(
            game.front.tick(),
            Some("Банды открыто перекрывают западные переулки")
        );
    }

    #[test]
    fn dead_end_and_broken_edge_are_rejected() {
        let dead_end = graph(vec![
            node(
                "start",
                true,
                false,
                vec![("middle", false), ("finale", false)],
            ),
            node("middle", false, false, vec![]),
            node("finale", false, true, vec![]),
        ]);
        assert_eq!(
            dead_end.validate().unwrap_err(),
            vec![ScenarioError::NoPathToFinale {
                scene: "middle".into()
            }]
        );

        let broken = graph(vec![
            node(
                "start",
                true,
                false,
                vec![("ghost", false), ("finale", false)],
            ),
            node("finale", false, true, vec![]),
        ]);
        assert!(
            broken
                .validate()
                .unwrap_err()
                .contains(&ScenarioError::UnknownEdgeTarget {
                    from: "start".into(),
                    to: "ghost".into(),
                })
        );
    }
}
