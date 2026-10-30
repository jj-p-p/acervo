//! Núcleo de Acervo. Ver `docs/01-arquitectura.md`.
//!
//! Dueños de cada módulo durante la fase 1 (pistas paralelas, `docs/02-plan.md`):
//! - Contratos (principal): `model`, `platform`, `hash`.
//! - Pista B (análisis y plan): `scan`, `dedupe`, `dates`, `naming`, `phash`, `plan`, `pipeline`.
//! - Pista C (persistencia y ejecución): `db`, `library`, `query`, `execute`, `adjust`, `xmp`.
//! - Pista D (caras): `faces`.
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
