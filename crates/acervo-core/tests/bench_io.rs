//! Mediciones de rendimiento de la importación y de la comparación byte a byte (ADR-0023).
//! No son pruebas: van marcadas `#[ignore]` y se corren a mano, en modo release:
//!
//! ```text
//! cargo test --release -p acervo-core --test bench_io -- --ignored --nocapture --test-threads 1
//! ```
//!
//! Todo ocurre en carpetas temporales (`tempfile`), nunca en rutas del usuario. En un SSD y
//! con la caché del sistema los números no son los de un disco mecánico: sirven para comparar
//! dos versiones del código en la misma máquina (pasadas por byte, llamadas de sincronización,
//! transacciones), no para predecir horas. El modelo para discos mecánicos está en
//! `docs/rendimiento-2026-10.md`.

mod exec_support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use acervo_core::execute::execute_with_workers;
use acervo_core::model::*;
use acervo_core::platform::{FsOps, StdFs};
use exec_support::*;

/// Contenido pseudoaleatorio (no comprimible ni repetido entre archivos).
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

fn mb_s(bytes: u64, d: Duration) -> f64 {
    bytes as f64 / 1e6 / d.as_secs_f64()
}

/// Importa en modo mover `count` archivos de `size` bytes con 4 hilos y devuelve el tiempo.
fn import_run(count: usize, size: usize, cross: bool) -> (Duration, u64) {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    for i in 0..count {
        let p = env.file(&format!("tarjeta/{:03}/DSC{i:05}.ARW", i / 200), &noise(i as u64 + 1, size));
        let a = stamped(analyzed(&p, MediaKind::Raw, None));
        b.import(a, &format!("2020/01/f{i:05}.arw"), Category::Dated, Some(dt(2020, 1, 1, 0, 0, 0)));
    }
    let fs: &dyn FsOps = if cross { &CrossFs } else { &StdFs };
    let t = Instant::now();
    let r = execute_with_workers(
        &env.lib,
        &b.plan,
        &b.analyzed,
        ImportMode::Move,
        std::slice::from_ref(&env.src),
        fs,
        &no_progress,
        &not_cancelled(),
        acervo_core::execute::EXEC_WORKERS,
    )
    .unwrap();
    let d = t.elapsed();
    assert_eq!(r.imported as usize, count, "{:?}", r.failed);
    if cross {
        assert_eq!(r.sources_removed as usize, count, "{:?}", r.sources_kept);
    }
    (d, (count * size) as u64)
}

fn report(name: &str, runs: usize, f: impl Fn() -> (Duration, u64, usize)) {
    let mut times = Vec::new();
    let (mut bytes, mut files) = (0, 0);
    for _ in 0..runs {
        let (d, b, n) = f();
        times.push(d);
        bytes = b;
        files = n;
    }
    let m = median(times.clone());
    println!(
        "BENCH {name}: mediana {:.3} s ({} corridas: {}), {:.1} MB/s, {:.2} ms/archivo",
        m.as_secs_f64(),
        runs,
        times.iter().map(|t| format!("{:.3}", t.as_secs_f64())).collect::<Vec<_>>().join(" "),
        mb_s(bytes, m),
        m.as_secs_f64() * 1000.0 / files.max(1) as f64
    );
}

#[test]
#[ignore = "medición: cargo test --release -- --ignored bench_"]
fn bench_import_cross_volume_large_files() {
    // Videos grandes: lo que domina los bytes de la importación real.
    report("mover entre volumenes, 6 x 160 MiB", 3, || {
        let (d, b) = import_run(6, 160 << 20, true);
        (d, b, 6)
    });
}

#[test]
#[ignore = "medición: cargo test --release -- --ignored bench_"]
fn bench_import_cross_volume_small_files() {
    // Fotos chicas: domina el costo fijo por archivo (sincronizaciones y diario).
    report("mover entre volumenes, 800 x 256 KiB", 3, || {
        let (d, b) = import_run(800, 256 << 10, true);
        (d, b, 800)
    });
}

#[test]
#[ignore = "medición: cargo test --release -- --ignored bench_"]
fn bench_import_same_volume_moves() {
    // Renombres en el mismo volumen (ADR-0019): solo diario y metadatos.
    report("mover en el mismo volumen, 2000 x 16 KiB", 3, || {
        let (d, b) = import_run(2000, 16 << 10, false);
        (d, b, 2000)
    });
}

fn pairs(dir: &Path, count: usize, size: usize) -> Vec<(PathBuf, PathBuf)> {
    (0..count)
        .map(|i| {
            let data = noise(1000 + i as u64, size);
            let a = dir.join(format!("a{i}"));
            let b = dir.join(format!("b{i}"));
            std::fs::write(&a, &data).unwrap();
            std::fs::write(&b, &data).unwrap();
            (a, b)
        })
        .collect()
}

#[test]
#[ignore = "medición: cargo test --release -- --ignored bench_"]
fn bench_compare_byte_to_byte() {
    let dir = tempfile::tempdir().unwrap();
    let size = 256 << 20;
    let ps = pairs(dir.path(), 4, size);
    report("comparar copias identicas (files_equal), 4 x 256 MiB", 3, || {
        let t = Instant::now();
        for (a, b) in &ps {
            assert!(acervo_core::hash::files_equal(a, b).unwrap());
        }
        (t.elapsed(), (2 * size * ps.len()) as u64, ps.len())
    });
    report("verificar copia sin cache contra el original (check_copy), 4 x 256 MiB", 3, || {
        let t = Instant::now();
        for (a, b) in &ps {
            assert!(acervo_core::hash::check_copy_uncached(a, b).unwrap().equal);
        }
        (t.elapsed(), (2 * size * ps.len()) as u64, ps.len())
    });
}

#[test]
#[ignore = "medición: cargo test --release -- --ignored bench_"]
fn bench_journal_commits() {
    // Una transacción del diario que espera al disco frente a una que no (ADR-0023).
    let env = Env::new();
    let n = 1000;
    let one = |relaxed: bool| {
        let sql = "INSERT OR REPLACE INTO settings (key, value) VALUES ('bench', ?1)";
        let t = Instant::now();
        for i in 0..n {
            if relaxed {
                env.lib.db().relaxed_tx(|tx| {
                    tx.execute(sql, [i.to_string()])?;
                    Ok(())
                })
                .unwrap();
            } else {
                let mut conn = env.lib.db().conn();
                let tx = conn.transaction().unwrap();
                tx.execute(sql, [i.to_string()]).unwrap();
                tx.commit().unwrap();
            }
        }
        (t.elapsed(), 0, n)
    };
    report("1000 transacciones con espera al disco (FULL)", 3, || one(false));
    report("1000 transacciones sin espera (relaxed_tx)", 3, || one(true));
}
