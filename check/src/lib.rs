//! A reference executor and a differential checker for the Manifold engine.
//!
//! The checker makes up plans, data and schedules, runs each case through the engine's public
//! interface and through a naive executor that builds a value tree, and compares the two.
//!
//! A case is a string of bytes and nothing else. The first part of it makes a
//! [`Model`](model::Model): positions, fields, data and conditions. The second part makes
//! [`Rendering`](render::Rendering)s: for each field a way to compute it, and a schedule. What is
//! left of it gives fields of the model arguments, and the request variables to take them from, and
//! says which limits the first rendering runs with once more, what fields and loaders cost, which
//! objects one key finds, which recipes for arguments fail, which leaves are enums, how the
//! observer of the requests takes what it is told, whether they run without one as well, what
//! batchers and resolvers do when a request runs out of points, and last which rules stand before
//! fields and positions, and whom they say no to. The model alone decides the response, so every
//! rendering must give the same one, and it must be the one that [`mod@reference`] gives.
//!
//! | Module | What it is |
//! |---|---|
//! | `choices` | the bytes of a case, read as decisions |
//! | `model` | what a case asks for and what its data is |
//! | `json` | value trees and a strict parser |
//! | `reference` | the naive executor |
//! | `render` | one way to compute a model with the engine: kernels, a plan, a schedule |
//! | `typed` | the same through the typed crate: resolvers and loaders |
//! | `rig` | what kernels report to while a request runs: events, drops, calls |
//! | `ledger` | the work that an observer is told of, and the rules for it |
//! | `limits` | limits of a request, and what is known of one that has some |
//! | `runner` | a case run and judged |
//! | `shrink` | a failing case made smaller |
//! | `cover` | counters of what the cases exercised |

pub mod choices;
pub mod cover;
pub mod json;
pub mod ledger;
pub mod limits;
pub mod model;
pub mod reference;
pub mod render;
pub mod rig;
pub mod runner;
pub mod shrink;
pub mod typed;
