//! Core turn orchestrator, window state machine coordination, strict Tool Calling loop,
//! undo snapshots, and campaign lifecycle.

pub mod coordinator;

pub use coordinator::{EngineError, TurnCoordinator, WindowResolution};
