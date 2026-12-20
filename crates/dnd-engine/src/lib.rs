//! Core turn orchestrator, window state machine coordination, strict Tool Calling loop,
//! undo snapshots, and campaign lifecycle.

pub mod coordinator;
pub mod scenario_gen;
pub mod v012;

pub use coordinator::{EngineError, TurnCoordinator, WindowResolution};
pub use v012::SecretStub;
