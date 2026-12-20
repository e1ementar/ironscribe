//! Core turn orchestrator, window state machine coordination, strict Tool Calling loop,
//! undo snapshots, and campaign lifecycle.

pub mod coordinator;
pub(crate) mod dm_prompt;
pub(crate) mod scenario_builder;
pub mod scenario_gen;
pub(crate) mod stakes;
pub mod v012;

pub use coordinator::{EngineError, TurnCoordinator, WindowResolution};
pub use v012::SecretStub;
