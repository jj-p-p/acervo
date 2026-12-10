//! Acervo core. See `docs/01-arquitectura.md`.
//!
//! Module owners during phase 1 (parallel tracks, `docs/02-plan.md`):
//! - Contracts (main): `model`, `platform`, `hash`.
//! - Track B (analysis and plan): `scan`, `dedupe`, `dates`, `naming`, `phash`, `plan`, `pipeline`.
//! - Track C (persistence and execution): `db`, `library`, `query`, `execute`, `adjust`, `xmp`.
//! - Track D (faces): `faces`.
//! - Pista F (lugares): `geo`.

pub mod model;
pub mod platform;
pub mod hash;

pub mod scan;
pub mod dedupe;
pub mod dates;
pub mod naming;
pub mod phash;
pub mod plan;
pub mod pipeline;
pub mod analysis_cache;

pub mod db;
pub mod library;
pub mod query;
pub mod execute;
pub mod adjust;
pub mod xmp;
pub mod release;
pub mod verify;

pub mod faces;
pub mod video_faces;
pub mod geo;
pub mod video;
pub mod enhance;
pub mod derived;

pub use model::*;
