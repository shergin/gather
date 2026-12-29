//! What a pure field of the baselines returns. The engine's own `Bubble` can be made only by
//! the engine.

/// A non-null violation, on its way to the nearest nullable parent.
#[derive(Debug)]
pub struct Bubble;

pub type Flow = Result<(), Bubble>;
