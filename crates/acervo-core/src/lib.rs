//! Acervo core. See `docs/01-arquitectura.md`.
//!
//! Module owners during phase 1 (parallel tracks, `docs/02-plan.md`):
//! - Contracts (main): `model`, `platform`, `hash`.
//! - Track B (analysis and plan): `scan`, `dedupe`, `dates`, `naming`, `phash`, `plan`, `pipeline`.
//! - Track C (persistence and execution): `db`, `library`, `query`, `execute`, `adjust`, `xmp`.
//! - Track D (faces): `faces`.
//! - Track F (places): `geo`.

pub mod hash;
pub mod model;
pub mod platform;

pub mod analysis_cache;
pub mod dates;
pub mod dedupe;
pub mod naming;
pub mod phash;
pub mod pipeline;
pub mod plan;
pub mod scan;

pub mod adjust;
pub mod db;
pub mod execute;
pub mod library;
pub mod query;
pub mod release;
pub mod verify;
pub mod xmp;

pub mod derived;
pub mod enhance;
pub mod faces;
pub mod geo;
pub mod video;
pub mod video_faces;

pub use model::*;
