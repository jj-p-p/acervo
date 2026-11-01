//! Base de datos de la biblioteca (`<Biblioteca>/.acervo/acervo.db`, ADR-0007 y ADR-0008).
//!
//! SQLite en modo WAL con `synchronous=FULL` y claves foráneas activas. El esquema se
//! migra con `user_version`. La conexión vive tras un `Mutex` para que `Library` sea
//! `Send + Sync`; cada operación toma el candado el tiempo justo.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use crate::model::{
    Category, CompanionKind, DateSource, DateTime, ExclusionReason, Hash32, ImportMode,
    MediaKind, VersionKind,
};

pub mod faces;

/// Error del núcleo en persistencia y ejecución.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("error de la base de datos: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("error de archivo: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("espacio insuficiente: se necesitan {needed} bytes y hay {free} libres")]
    NoSpace { needed: u64, free: u64 },
    /// Otra instancia (esta app u otro proceso) tiene abierta la biblioteca (ADR-0024).
    #[error("la biblioteca {0} ya está abierta en otra ventana de Acervo o todavía se está cerrando; espera unos segundos y vuelve a intentarlo")]
    Locked(String),
    /// Error grave a mitad de una importación, con el lote ya empezado (ADR-0024). Lo hecho
    /// quedó en el diario; el plan no se puede volver a ejecutar tal cual.
    #[error("la importación se interrumpió por un error grave ({cause}); lo ya hecho quedó registrado en el lote {batch}{}", interrupted_tail(*.recovered))]
    Interrupted { batch: i64, cause: String, recovered: bool },
}

pub type Result<T> = std::result::Result<T, Error>;

fn interrupted_tail(recovered: bool) -> &'static str {
    if recovered {
        " y se cerró"
    } else {
        "; se terminará de cerrar al volver a abrir la biblioteca"
    }
}

/// Estados de `items.thumb_state` y `items.faces_state` (trabajo en segundo plano).
pub const WORK_PENDING: i64 = 0;
pub const WORK_DONE: i64 = 1;
pub const WORK_FAILED: i64 = 2;
/// El trabajador lo está procesando: se anota (y se confirma) antes de decodificar, para que
/// un cierre abrupto en un códec no lo reintente en cada arranque (ADR-0024).
pub const WORK_IN_PROGRESS: i64 = 3;

/// Versión del esquema que entiende este código.
pub const SCHEMA_VERSION: i64 = 7;

/// v2: lo que el plan necesita para reconocer clones de un maestro que ya está en la
/// biblioteca en una importación posterior (ADR-0015): captura EXIF con subsegundo y medidas
/// de la miniatura. Los ítems anteriores se completan con lo que ya se sabe.
/// Índices de las consultas de Eliminar clones: sin ellos, una importación grande tardaba
/// minutos en armar la lista con la base bloqueada.
const MIGRATION_3: &str = r#"
CREATE INDEX IF NOT EXISTS items_batch_original ON items (batch_id, original_path);
CREATE INDEX IF NOT EXISTS ops_src ON ops (src);
CREATE INDEX IF NOT EXISTS excluded_batch_reason ON excluded (batch_id, reason);
"#;

/// Índice de la salvaguarda de Eliminar clones, que busca cada archivo preparado por su
/// destino: sin él, cada eliminación recorría todas las operaciones del lote.
const MIGRATION_6: &str = r#"
CREATE INDEX IF NOT EXISTS ops_batch_dst ON ops (batch_id, dst);
"#;

/// Índice de "¿ya se eliminó este archivo preparado?" (lista de liberaciones pendientes y
/// archivos por eliminar): sin él, cada archivo preparado recorría todo su lote.
/// El de la salvaguarda pasa a incluir el tipo: con dos índices de igual prefijo el
/// planificador podía elegir el que no busca por destino.
const MIGRATION_7: &str = r#"
DROP INDEX IF EXISTS ops_batch_dst;
CREATE INDEX IF NOT EXISTS ops_batch_kind_dst ON ops (batch_id, kind, dst);
CREATE INDEX IF NOT EXISTS ops_batch_kind_src ON ops (batch_id, kind, src);
"#;

const MIGRATION_2: &str = r#"
ALTER TABLE items ADD COLUMN exif_capture TEXT;
ALTER TABLE items ADD COLUMN exif_subsec INTEGER;
ALTER TABLE items ADD COLUMN thumb_w INTEGER;
ALTER TABLE items ADD COLUMN thumb_h INTEGER;
UPDATE items SET exif_capture = capture WHERE date_source IN ('exif', 'exif_digitized');
UPDATE items SET thumb_w = CASE WHEN orientation BETWEEN 5 AND 8 THEN height ELSE width END,
                 thumb_h = CASE WHEN orientation BETWEEN 5 AND 8 THEN width ELSE height END
 WHERE width IS NOT NULL AND height IS NOT NULL;
"#;

/// v4: caras en videos y asignación automática (ADR-0020). `frame_ms` es el instante del
/// fotograma de donde salió la cara (NULL en fotos); `auto_assigned` marca las caras que el
/// trabajador asignó solo a una persona. Las versiones anteriores marcaban los videos como
/// procesados sin mirarlos: vuelven a la cola los que no tienen caras.
const MIGRATION_4: &str = r#"
ALTER TABLE faces ADD COLUMN frame_ms INTEGER;
ALTER TABLE faces ADD COLUMN auto_assigned INTEGER NOT NULL DEFAULT 0;
UPDATE items SET faces_state = 0
 WHERE kind = 'video' AND faces_state != 0
   AND NOT EXISTS (SELECT 1 FROM faces f WHERE f.item_id = items.id);
"#;


/// v5: versiones mejoradas de videos (ADR-0022). Amplía tres restricciones `CHECK`: el tipo
/// de versión `enhanced`, el lote `enhance` y la operación `generate` (archivo que genera la
/// app). SQLite no altera restricciones; se sigue el procedimiento documentado para quitarlas
/// o ampliarlas (`writable_schema`, sección 7 de "ALTER TABLE"): se reescribe el SQL de cada
/// tabla, se sube `schema_version` y se verifica la integridad, todo en la transacción de la
/// migración. Las filas existentes cumplen la restricción nueva (es más amplia).
const MIGRATION_5: [(&str, &str, &str); 3] = [
    ("items", "'export', 'resized'))", "'export', 'resized', 'enhanced'))"),
    ("batches", "'import', 'adjust', 'release'))", "'import', 'adjust', 'release', 'enhance'))"),
    ("ops", "'rename', 'stage', 'delete'))", "'rename', 'stage', 'delete', 'generate'))"),
];

fn migrate_5(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let mut new_sql = Vec::new();
    for (table, from, to) in MIGRATION_5 {
        let sql: String = tx.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))?;
        if sql.contains(to) {
            continue;
        }
        if sql.matches(from).count() != 1 {
            return Err(Error::Invalid(format!("esquema inesperado en la tabla {table}; no se migra")));
        }
        new_sql.push((table, sql.replacen(from, to, 1)));
    }
    if new_sql.is_empty() {
        return Ok(());
    }
    let version: i64 = tx.query_row("PRAGMA schema_version", [], |r| r.get(0))?;
    tx.pragma_update(None, "writable_schema", "ON")?;
    let written = (|| -> Result<()> {
        for (table, sql) in &new_sql {
            let n = tx.execute("UPDATE sqlite_master SET sql = ?1 WHERE type = 'table' AND name = ?2", params![sql, table])?;
            if n != 1 {
                return Err(Error::Invalid(format!("no se pudo actualizar la tabla {table}")));
            }
        }
        tx.pragma_update(None, "schema_version", version + 1)?;
        Ok(())
    })();
    tx.pragma_update(None, "writable_schema", "OFF")?;
    written?;
    let check: String = tx.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Err(Error::Invalid(format!("la migración dejó la base inconsistente ({check}); no se aplica")));
    }
    Ok(())
}
const MIGRATION_1: &str = r#"
CREATE TABLE batches (
    id          INTEGER PRIMARY KEY,
    kind        TEXT NOT NULL CHECK (kind IN ('import', 'adjust', 'release')),
    mode        TEXT CHECK (mode IN ('copy', 'move')),
    -- Lote de liberación: lote de importación del que salen sus candidatos (ADR-0014).
    parent_batch INTEGER REFERENCES batches(id),
    sources     TEXT NOT NULL DEFAULT '[]',
    state       TEXT NOT NULL CHECK (state IN ('running', 'done', 'failed', 'cancelled', 'undone')),
    started_at  TEXT NOT NULL,
    finished_at TEXT
);

CREATE TABLE items (
    id            INTEGER PRIMARY KEY,
    rel_path      TEXT NOT NULL UNIQUE COLLATE NOCASE,
    hash          BLOB NOT NULL,
    size          INTEGER NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('image', 'raw', 'video')),
    format        TEXT NOT NULL,
    category      TEXT NOT NULL CHECK (category IN ('dated', 'screenshot', 'undated')),
    capture       TEXT,
    date_source   TEXT,
    make          TEXT,
    model         TEXT,
    serial        TEXT,
    lens          TEXT,
    software      TEXT,
    iso           INTEGER,
    exposure      TEXT,
    f_number      REAL,
    focal_mm      REAL,
    width         INTEGER,
    height        INTEGER,
    orientation   INTEGER,
    duration_ms   INTEGER,
    lat           REAL,
    lon           REAL,
    city          TEXT,
    region        TEXT,
    country       TEXT,
    country_code  TEXT,
    rating        INTEGER NOT NULL DEFAULT 0 CHECK (rating BETWEEN 0 AND 5),
    favorite      INTEGER NOT NULL DEFAULT 0,
    description   TEXT NOT NULL DEFAULT '',
    dhash         INTEGER,
    original_path TEXT NOT NULL,
    original_name TEXT NOT NULL,
    batch_id      INTEGER REFERENCES batches(id),
    added_at      TEXT NOT NULL,
    thumb_state   INTEGER NOT NULL DEFAULT 0,
    faces_state   INTEGER NOT NULL DEFAULT 0,
    -- Familia de versiones de una misma toma (ADR-0016): estable dentro de la biblioteca.
    family_id     INTEGER,
    version_kind  TEXT CHECK (version_kind IN ('raw', 'camera_jpeg', 'export', 'resized')),
    is_master     INTEGER NOT NULL DEFAULT 1,
    -- 1 mientras la operación que lo trae a la biblioteca no termina (ADR-0007).
    pending       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX items_capture ON items (capture);
CREATE INDEX items_hash ON items (hash);
CREATE INDEX items_batch ON items (batch_id);
CREATE INDEX items_faces_state ON items (faces_state);
CREATE INDEX items_thumb_state ON items (thumb_state);
CREATE INDEX items_family ON items (family_id);

CREATE TABLE companions (
    id       INTEGER PRIMARY KEY,
    item_id  INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    rel_path TEXT NOT NULL UNIQUE COLLATE NOCASE,
    kind     TEXT NOT NULL,
    hash     BLOB NOT NULL,
    size     INTEGER NOT NULL,
    pending  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX companions_item ON companions (item_id);

CREATE TABLE tags (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE
);
CREATE TABLE item_tags (
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    tag_id  INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (item_id, tag_id)
);
CREATE INDEX item_tags_tag ON item_tags (tag_id);

CREATE TABLE people (
    id            INTEGER PRIMARY KEY,
    name          TEXT NOT NULL UNIQUE COLLATE NOCASE,
    cover_face_id INTEGER,
    created_at    TEXT NOT NULL
);

CREATE TABLE faces (
    id                  INTEGER PRIMARY KEY,
    item_id             INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    x REAL NOT NULL, y REAL NOT NULL, w REAL NOT NULL, h REAL NOT NULL,
    score               REAL NOT NULL,
    landmarks           BLOB NOT NULL,
    embedding           BLOB NOT NULL,
    person_id           INTEGER REFERENCES people(id) ON DELETE SET NULL,
    cluster_id          INTEGER,
    suggested_person_id INTEGER REFERENCES people(id) ON DELETE SET NULL,
    dismissed           INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX faces_item ON faces (item_id);
CREATE INDEX faces_person ON faces (person_id);
CREATE INDEX faces_cluster ON faces (cluster_id);
CREATE INDEX faces_suggested ON faces (suggested_person_id);

CREATE TABLE face_rejections (
    face_id   INTEGER NOT NULL REFERENCES faces(id) ON DELETE CASCADE,
    person_id INTEGER NOT NULL REFERENCES people(id) ON DELETE CASCADE,
    PRIMARY KEY (face_id, person_id)
);

CREATE TABLE ops (
    id       INTEGER PRIMARY KEY,
    batch_id INTEGER NOT NULL REFERENCES batches(id),
    seq      INTEGER NOT NULL,
    kind     TEXT NOT NULL CHECK (kind IN ('copy', 'move', 'remove_source', 'rename', 'stage', 'delete')),
    -- Origen: ruta absoluta (importación, preparación y eliminación de liberar espacio) o
    -- relativa a la biblioteca con '/' (renombre de ajuste de fecha, `kind = 'rename'`).
    src      TEXT NOT NULL,
    -- Destino: relativo a la biblioteca con '/', salvo en `stage` y `delete` (absoluto,
    -- dentro de "<disco>\Acervo - para liberar\<lote>").
    dst      TEXT NOT NULL,
    size     INTEGER NOT NULL,
    hash     BLOB NOT NULL,
    state    TEXT NOT NULL CHECK (state IN ('pending', 'done', 'failed', 'undoing', 'undone')),
    error    TEXT,
    item_id  INTEGER,
    companion_id INTEGER,
    -- JSON con datos extra (ajuste de fecha: valores anteriores y nuevos del ítem).
    data     TEXT
);
CREATE INDEX ops_batch ON ops (batch_id, seq);
CREATE INDEX ops_state ON ops (state);
CREATE INDEX ops_item ON ops (item_id);

CREATE TABLE excluded (
    id       INTEGER PRIMARY KEY,
    batch_id INTEGER NOT NULL REFERENCES batches(id),
    path     TEXT NOT NULL,
    hash     BLOB NOT NULL,
    reason   TEXT NOT NULL,
    keeper   TEXT,
    family_id    INTEGER,
    version_kind TEXT
);
CREATE INDEX excluded_batch ON excluded (batch_id);

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

/// Conexión a la base de una biblioteca.
pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    /// Abre (o crea) la base en `path` y aplica las migraciones pendientes.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// Base en memoria, para pruebas.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        // `journal_mode` devuelve una fila; en memoria queda en "memory", y está bien.
        let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    /// Toma la conexión. Un pánico previo con el candado tomado no invalida la base
    /// (SQLite garantiza la atomicidad), así que se recupera el guardia envenenado.
    pub fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ejecuta `f` en una transacción cuyo cierre no espera al disco (`synchronous=NORMAL`
    /// solo para ella; ADR-0023). En WAL la base nunca queda inconsistente, pero un corte de
    /// luz puede deshacer esta transacción: úsese SOLO para marcar como hecha una operación
    /// cuyo resultado la recuperación vuelve a comprobar en el disco (una operación
    /// pendiente se da por hecha si el disco lo confirma). La siguiente transacción normal
    /// lleva también esta al disco.
    pub fn relaxed_tx<T>(&self, f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.conn();
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let result = (|| -> Result<T> {
            let tx = conn.transaction()?;
            let v = f(&tx)?;
            tx.commit()?;
            Ok(v)
        })();
        // Siempre vuelve a FULL, también si la transacción falló.
        let restored = conn.pragma_update(None, "synchronous", "FULL");
        let v = result?;
        restored?;
        Ok(v)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Cantidad de ítems visibles (sin los pendientes).
    pub fn item_count(&self) -> Result<u64> {
        let n: i64 =
            self.conn().query_row("SELECT COUNT(*) FROM items WHERE pending = 0", [], |r| r.get(0))?;
        Ok(n as u64)
    }

    /// Ítems cuyo estado de caras es `state` (0 = pendiente): primero las fotos y después los
    /// videos (cuestan una docena de fotos cada uno, ADR-0020), por id ascendente.
    pub fn items_by_faces_state(&self, state: i64, limit: u32) -> Result<Vec<WorkItem>> {
        self.work_items(WorkColumn::Faces, state, limit)
    }

    /// Ítems cuyo estado de miniatura es `state` (0 = pendiente), por id ascendente.
    pub fn items_by_thumb_state(&self, state: i64, limit: u32) -> Result<Vec<WorkItem>> {
        self.work_items(WorkColumn::Thumb, state, limit)
    }

    fn work_items(&self, column: WorkColumn, state: i64, limit: u32) -> Result<Vec<WorkItem>> {
        let sql = format!(
            "SELECT id, rel_path, hash, kind FROM items
             WHERE pending = 0 AND {} = ?1 ORDER BY {} LIMIT ?2",
            column.name(),
            column.order()
        );
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![state, limit], |r| {
            Ok(WorkItem {
                id: r.get(0)?,
                rel_path: r.get(1)?,
                hash: blob_hash(r.get::<_, Vec<u8>>(2)?),
                kind: kind_from_str(&r.get::<_, String>(3)?).unwrap_or(MediaKind::Image),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Cantidad de ítems por estado de caras: (pendientes, terminados).
    pub fn faces_progress(&self) -> Result<(u64, u64)> {
        let conn = self.conn();
        let pending: i64 = conn.query_row(
            "SELECT COUNT(*) FROM items WHERE pending = 0 AND faces_state = 0",
            [],
            |r| r.get(0),
        )?;
        let done: i64 =
            conn.query_row("SELECT COUNT(*) FROM items WHERE pending = 0 AND faces_state != 0", [], |r| r.get(0))?;
        Ok((pending as u64, done as u64))
    }

    pub fn set_faces_state(&self, item_id: i64, state: i64) -> Result<()> {
        self.conn().execute("UPDATE items SET faces_state = ?1 WHERE id = ?2", params![state, item_id])?;
        Ok(())
    }

    /// Marca como fallidas las miniaturas y caras que quedaron "en curso"
    /// ([`WORK_IN_PROGRESS`]) por un cierre abrupto. Devuelve cuántas cambió.
    pub fn fail_interrupted_work(&self) -> Result<usize> {
        let conn = self.conn();
        let a = conn.execute(
            "UPDATE items SET thumb_state = ?1 WHERE thumb_state = ?2",
            params![WORK_FAILED, WORK_IN_PROGRESS],
        )?;
        let b = conn.execute(
            "UPDATE items SET faces_state = ?1 WHERE faces_state = ?2",
            params![WORK_FAILED, WORK_IN_PROGRESS],
        )?;
        Ok(a + b)
    }

    pub fn set_thumb_state(&self, item_id: i64, state: i64) -> Result<()> {
        self.conn().execute("UPDATE items SET thumb_state = ?1 WHERE id = ?2", params![state, item_id])?;
        Ok(())
    }

    /// Asigna el lugar (geocodificación inversa) de un ítem.
    pub fn set_place(
        &self,
        item_id: i64,
        city: Option<&str>,
        region: Option<&str>,
        country: Option<&str>,
        country_code: Option<&str>,
    ) -> Result<()> {
        self.conn().execute(
            "UPDATE items SET city = ?1, region = ?2, country = ?3, country_code = ?4 WHERE id = ?5",
            params![city, region, country, country_code, item_id],
        )?;
        Ok(())
    }

    /// Ítems con GPS y sin lugar asignado: (id, lat, lon).
    pub fn items_without_place(&self, limit: u32) -> Result<Vec<(i64, f64, f64)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, lat, lon FROM items
             WHERE pending = 0 AND lat IS NOT NULL AND lon IS NOT NULL AND country IS NULL
             ORDER BY id LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[derive(Clone, Copy)]
enum WorkColumn {
    Faces,
    Thumb,
}

impl WorkColumn {
    fn name(self) -> &'static str {
        match self {
            WorkColumn::Faces => "faces_state",
            WorkColumn::Thumb => "thumb_state",
        }
    }

    fn order(self) -> &'static str {
        match self {
            WorkColumn::Faces => "(kind = 'video'), id",
            WorkColumn::Thumb => "id",
        }
    }
}

/// Ítem para los trabajos en segundo plano (miniaturas, caras).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkItem {
    pub id: i64,
    pub rel_path: String,
    pub hash: Hash32,
    pub kind: MediaKind,
}

/// Copia completa y consistente de la base (`VACUUM INTO`) junto a ella, antes de migrar una
/// biblioteca existente: `<base>.respaldo-v<N>`, con `N` la versión de antes. Si ya existe, se
/// conserva la primera. Una base en memoria no se respalda.
fn backup_before_migrating(conn: &Connection, version: i64) -> Result<()> {
    let Some(path) = conn.path().filter(|p| !p.is_empty()) else { return Ok(()) };
    let backup = format!("{path}.respaldo-v{version}");
    if Path::new(&backup).exists() {
        return Ok(());
    }
    conn.execute("VACUUM INTO ?1", [&backup])?;
    Ok(())
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(Error::Invalid(format!(
            "la biblioteca usa un esquema más nuevo ({version}) que esta versión de Acervo ({SCHEMA_VERSION})"
        )));
    }
    if (1..SCHEMA_VERSION).contains(&version) {
        backup_before_migrating(conn, version)?;
    }
    if version < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_1)?;
        tx.pragma_update(None, "user_version", 1)?;
        tx.commit()?;
    }
    if version < 2 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_2)?;
        tx.pragma_update(None, "user_version", 2)?;
        tx.commit()?;
    }
    if version < 3 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_3)?;
        tx.pragma_update(None, "user_version", 3)?;
        tx.commit()?;
    }
    if version < 4 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_4)?;
        tx.pragma_update(None, "user_version", 4)?;
        tx.commit()?;
    }
    if version < 5 {
        let tx = conn.transaction()?;
        migrate_5(&tx)?;
        tx.pragma_update(None, "user_version", 5)?;
        tx.commit()?;
    }
    if version < 6 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_6)?;
        tx.pragma_update(None, "user_version", 6)?;
        tx.commit()?;
    }
    if version < 7 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_7)?;
        tx.pragma_update(None, "user_version", 7)?;
        tx.commit()?;
    }
    Ok(())
}

// ------------------------------------------------------------------ conversiones

/// Fecha y hora actuales en UTC, ISO 8601 (`2026-10-27T12:00:00Z`).
pub fn now_iso() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let dt = DateTime::from_unix(secs);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    )
}

/// `AAAA-MM-DD hh:mm:ss`, la forma en que la base guarda las fechas de captura.
pub fn fmt_capture(dt: &DateTime) -> String {
    dt.to_string()
}

/// Inversa estricta de [`fmt_capture`]; también acepta `T` como separador.
pub fn parse_capture(s: &str) -> Option<DateTime> {
    let b = s.as_bytes();
    if b.len() != 19
        || b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b' ' && b[10] != b'T')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<u32> {
        let part = &s[r];
        if part.bytes().all(|c| c.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    DateTime::new(
        num(0..4)? as i32,
        num(5..7)? as u8,
        num(8..10)? as u8,
        num(11..13)? as u8,
        num(14..16)? as u8,
        num(17..19)? as u8,
    )
}

pub fn blob_hash(v: Vec<u8>) -> Hash32 {
    let mut out = [0u8; 32];
    let n = v.len().min(32);
    out[..n].copy_from_slice(&v[..n]);
    Hash32(out)
}

pub fn kind_str(k: MediaKind) -> &'static str {
    match k {
        MediaKind::Image => "image",
        MediaKind::Raw => "raw",
        MediaKind::Video => "video",
    }
}

pub fn kind_from_str(s: &str) -> Option<MediaKind> {
    match s {
        "image" => Some(MediaKind::Image),
        "raw" => Some(MediaKind::Raw),
        "video" => Some(MediaKind::Video),
        _ => None,
    }
}

pub fn category_str(c: Category) -> &'static str {
    match c {
        Category::Dated => "dated",
        Category::Screenshot => "screenshot",
        Category::Undated => "undated",
    }
}

pub fn category_from_str(s: &str) -> Option<Category> {
    match s {
        "dated" => Some(Category::Dated),
        "screenshot" => Some(Category::Screenshot),
        "undated" => Some(Category::Undated),
        _ => None,
    }
}

pub fn date_source_str(d: DateSource) -> &'static str {
    match d {
        DateSource::Exif => "exif",
        DateSource::ExifDigitized => "exif_digitized",
        DateSource::Video => "video",
        DateSource::SonyXml => "sony_xml",
        DateSource::FileName => "file_name",
        DateSource::FileNameAndMtime => "file_name_and_mtime",
        DateSource::FileNameDateOnly => "file_name_date_only",
        DateSource::Manual => "manual",
    }
}

pub fn date_source_from_str(s: &str) -> Option<DateSource> {
    Some(match s {
        "exif" => DateSource::Exif,
        "exif_digitized" => DateSource::ExifDigitized,
        "video" => DateSource::Video,
        "sony_xml" => DateSource::SonyXml,
        "file_name" => DateSource::FileName,
        "file_name_and_mtime" => DateSource::FileNameAndMtime,
        "file_name_date_only" => DateSource::FileNameDateOnly,
        "manual" => DateSource::Manual,
        _ => return None,
    })
}

pub fn companion_str(k: CompanionKind) -> &'static str {
    match k {
        CompanionKind::SonyXml => "sony_xml",
        CompanionKind::Thm => "thm",
        CompanionKind::Aae => "aae",
        CompanionKind::Xmp => "xmp",
        CompanionKind::Srt => "srt",
        CompanionKind::LiveVideo => "live_video",
    }
}

pub fn companion_from_str(s: &str) -> Option<CompanionKind> {
    Some(match s {
        "sony_xml" => CompanionKind::SonyXml,
        "thm" => CompanionKind::Thm,
        "aae" => CompanionKind::Aae,
        "xmp" => CompanionKind::Xmp,
        "srt" => CompanionKind::Srt,
        "live_video" => CompanionKind::LiveVideo,
        _ => return None,
    })
}

pub fn version_str(k: VersionKind) -> &'static str {
    match k {
        VersionKind::Raw => "raw",
        VersionKind::CameraJpeg => "camera_jpeg",
        VersionKind::Export => "export",
        VersionKind::Resized => "resized",
        VersionKind::Enhanced => "enhanced",
    }
}

pub fn version_from_str(s: &str) -> Option<VersionKind> {
    [VersionKind::Raw, VersionKind::CameraJpeg, VersionKind::Export, VersionKind::Resized, VersionKind::Enhanced]
        .into_iter()
        .find(|k| version_str(*k) == s)
}

pub fn mode_str(m: ImportMode) -> &'static str {
    match m {
        ImportMode::Copy => "copy",
        ImportMode::Move => "move",
    }
}

pub fn mode_from_str(s: &str) -> Option<ImportMode> {
    match s {
        "copy" => Some(ImportMode::Copy),
        "move" => Some(ImportMode::Move),
        _ => None,
    }
}

pub fn reason_str(r: ExclusionReason) -> &'static str {
    match r {
        ExclusionReason::Duplicate => "duplicate",
        ExclusionReason::AlreadyInLibrary => "already_in_library",
        ExclusionReason::RawTwin => "raw_twin",
        ExclusionReason::NearDuplicateDiscarded => "near_duplicate_discarded",
        ExclusionReason::Export => "export",
        ExclusionReason::Resized => "resized",
        ExclusionReason::RawDiscarded => "raw_discarded",
        ExclusionReason::CompanionOfExcluded => "companion_of_excluded",
        ExclusionReason::ExcludedFolder => "excluded_folder",
    }
}

/// Raíz de una ruta relativa: sin la extensión del nombre (`2019/03/a.arw` → `2019/03/a`).
pub fn rel_stem(rel: &str) -> &str {
    let name_start = rel.rfind('/').map(|i| i + 1).unwrap_or(0);
    match rel[name_start..].rfind('.') {
        Some(dot) if dot > 0 => &rel[..name_start + dot],
        _ => rel,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn relaxed_tx_commits_and_always_restores_full_sync() {
        let dir = tempfile::tempdir().unwrap();
        let db = super::Db::open(&dir.path().join("a.db")).unwrap();
        let sync = |db: &super::Db| -> i64 { db.conn().query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap() };
        assert_eq!(sync(&db), 2, "FULL al abrir");
        db.relaxed_tx(|tx| {
            tx.execute("INSERT INTO settings (key, value) VALUES ('a', '1')", [])?;
            Ok(())
        })
        .unwrap();
        assert_eq!(sync(&db), 2, "vuelve a FULL");
        // Un error dentro deshace la transacción y también vuelve a FULL.
        let err = db.relaxed_tx(|tx| {
            tx.execute("INSERT INTO settings (key, value) VALUES ('b', '2')", [])?;
            Err::<(), _>(super::Error::Invalid("falla".into()))
        });
        assert!(err.is_err());
        assert_eq!(sync(&db), 2);
        drop(db);
        // Lo confirmado está en la base al reabrir; lo fallido no.
        let db = super::Db::open(&dir.path().join("a.db")).unwrap();
        assert_eq!(db.setting("a").unwrap().as_deref(), Some("1"));
        assert_eq!(db.setting("b").unwrap(), None);
    }

    use super::*;

    #[test]
    fn creates_schema_and_reopens_without_migrating_twice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        {
            let db = Db::open(&path).unwrap();
            db.set_setting("tema", "oscuro").unwrap();
            let v: i64 = db.conn().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
            assert_eq!(v, SCHEMA_VERSION);
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.setting("tema").unwrap().as_deref(), Some("oscuro"));
        db.set_setting("tema", "claro").unwrap();
        assert_eq!(db.setting("tema").unwrap().as_deref(), Some("claro"));
        assert_eq!(db.setting("nada").unwrap(), None);
    }

    #[test]
    fn uses_wal_full_sync_and_foreign_keys() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("a.db")).unwrap();
        let conn = db.conn();
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        let sync: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap();
        let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "wal");
        assert_eq!(sync, 2, "FULL");
        assert_eq!(fk, 1);
    }

    #[test]
    fn migrates_a_v1_library_and_backfills_family_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v1.db");
        {
            let mut conn = Connection::open(&path).unwrap();
            let tx = conn.transaction().unwrap();
            tx.execute_batch(MIGRATION_1).unwrap();
            tx.pragma_update(None, "user_version", 1).unwrap();
            tx.commit().unwrap();
            for (rel, source, orientation) in [("a.arw", "exif", 6), ("b.jpg", "file_name", 1)] {
                conn.execute(
                    "INSERT INTO items (rel_path, hash, size, kind, format, category, capture, date_source,
                                        width, height, orientation, original_path, original_name, added_at)
                     VALUES (?1, ?2, 1, 'raw', 'arw', 'dated', '2019-03-12 18:42:07', ?3, 6000, 4000, ?4, 'x', 'x', 'now')",
                    rusqlite::params![rel, vec![0u8; 32], source, orientation],
                )
                .unwrap();
            }
        }
        let db = Db::open(&path).unwrap();
        let conn = db.conn();
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        let row = |rel: &str| -> (Option<String>, Option<i64>, Option<i64>) {
            conn.query_row("SELECT exif_capture, thumb_w, thumb_h FROM items WHERE rel_path = ?1", [rel], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap()
        };
        assert_eq!(row("a.arw"), (Some("2019-03-12 18:42:07".into()), Some(4000), Some(6000)), "orientación 6: girada");
        assert_eq!(row("b.jpg"), (None, Some(6000), Some(4000)), "la fecha del nombre no es EXIF");
        drop(conn);
        drop(db);

        // Antes de migrar quedó un respaldo completo con el esquema y los datos de antes.
        let backup = dir.path().join("v1.db.respaldo-v1");
        let old = Connection::open(&backup).unwrap();
        let v: i64 = old.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 1);
        let n: i64 = old.query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        drop(old);
        // Una base al día no genera respaldos nuevos.
        drop(Db::open(&path).unwrap());
        let backups = std::fs::read_dir(dir.path()).unwrap().filter(|e| {
            e.as_ref().unwrap().file_name().to_string_lossy().contains(".respaldo-")
        });
        assert_eq!(backups.count(), 1);
    }

    /// Base v4 como la dejaban las versiones anteriores, con datos en las tres tablas.
    fn v4_library(path: &Path) {
        let mut conn = Connection::open(path).unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute_batch(MIGRATION_1).unwrap();
        tx.execute_batch(MIGRATION_2).unwrap();
        tx.execute_batch(MIGRATION_3).unwrap();
        tx.execute_batch(MIGRATION_4).unwrap();
        tx.pragma_update(None, "user_version", 4).unwrap();
        tx.commit().unwrap();
        conn.execute("INSERT INTO batches (kind, state, started_at) VALUES ('import', 'done', 'now')", []).unwrap();
        conn.execute(
            "INSERT INTO items (rel_path, hash, size, kind, format, category, original_path, original_name, added_at,
                                batch_id, family_id, version_kind, is_master)
             VALUES ('2019/a.mts', ?1, 5, 'video', 'mts', 'dated', 'x', 'x', 'now', 1, 7, 'export', 0)",
            [vec![1u8; 32]],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, item_id) VALUES (1, 1, 'copy', 'C:/x', '2019/a.mts', 5, ?1, 'done', 1)",
            [vec![1u8; 32]],
        )
        .unwrap();
    }

    #[test]
    fn migration_5_widens_the_checks_and_keeps_the_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v4.db");
        v4_library(&path);
        {
            let db = Db::open(&path).unwrap();
            let conn = db.conn();
            let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
            assert_eq!(v, SCHEMA_VERSION);
            let kept: (String, i64, String) =
                conn.query_row("SELECT rel_path, family_id, version_kind FROM items", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
            assert_eq!(kept, ("2019/a.mts".into(), 7, "export".into()));
            assert_eq!(conn.query_row("SELECT COUNT(*) FROM ops", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
            // Los valores nuevos entran.
            conn.execute("INSERT INTO batches (kind, state, started_at) VALUES ('enhance', 'running', 'now')", []).unwrap();
            conn.execute(
                "INSERT INTO items (rel_path, hash, size, kind, format, category, original_path, original_name, added_at, version_kind, is_master)
                 VALUES ('2019/a (mejorada).mp4', ?1, 5, 'video', 'mp4', 'dated', 'x', 'x', 'now', 'enhanced', 0)",
                [vec![2u8; 32]],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state) VALUES (2, 1, 'generate', 'C:/x', 'y', 0, ?1, 'pending')",
                [vec![0u8; 32]],
            )
            .unwrap();
            // Las restricciones siguen rechazando lo que no corresponde.
            assert!(conn.execute("INSERT INTO batches (kind, state, started_at) VALUES ('otro', 'done', 'now')", []).is_err());
            assert!(conn
                .execute(
                    "INSERT INTO items (rel_path, hash, size, kind, format, category, original_path, original_name, added_at, version_kind)
                     VALUES ('z', ?1, 1, 'video', 'mp4', 'dated', 'x', 'x', 'now', 'mejorada')",
                    [vec![3u8; 32]],
                )
                .is_err());
            assert!(conn
                .execute("INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state) VALUES (2, 2, 'borrar', 'a', 'b', 0, x'00', 'pending')", [])
                .is_err());
            let check: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
            assert_eq!(check, "ok");
        }
        // Reabrir no vuelve a migrar ni falla, y una base nueva nace con v5.
        drop(Db::open(&path).unwrap());
        let fresh = Db::open_in_memory().unwrap();
        fresh.conn().execute("INSERT INTO batches (kind, state, started_at) VALUES ('enhance', 'done', 'now')", []).unwrap();
    }

    #[test]
    fn migration_5_refuses_an_unexpected_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("raro.db");
        v4_library(&path);
        {
            // Una base cuyo SQL no tiene la forma esperada (editada a mano, otra herramienta).
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "writable_schema", "ON").unwrap();
            conn.execute("UPDATE sqlite_master SET sql = replace(sql, 'CHECK (kind IN (''import'', ''adjust'', ''release''))', '') WHERE name = 'batches'", [])
                .unwrap();
            let v: i64 = conn.query_row("PRAGMA schema_version", [], |r| r.get(0)).unwrap();
            conn.pragma_update(None, "schema_version", v + 1).unwrap();
        }
        assert!(matches!(Db::open(&path), Err(Error::Invalid(m)) if m.contains("batches")));
        // No quedó a medias: sigue en v4.
        let conn = Connection::open(&path).unwrap();
        assert_eq!(conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 4);
    }

    fn insert_item(conn: &Connection, rel: &str, kind: &str, faces_state: i64) -> i64 {
        conn.execute(
            "INSERT INTO items (rel_path, hash, size, kind, format, category, capture, date_source,
                                width, height, orientation, original_path, original_name, added_at, faces_state)
             VALUES (?1, ?2, 1, ?3, 'mp4', 'dated', NULL, NULL, 10, 10, 1, 'x', 'x', 'now', ?4)",
            rusqlite::params![rel, rel.as_bytes().iter().copied().chain(std::iter::repeat(0)).take(32).collect::<Vec<u8>>(), kind, faces_state],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn migration_4_adds_frame_time_and_requeues_videos_never_analyzed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v2.db");
        let (photo, video, video_with_face, failed_video) = {
            let mut conn = Connection::open(&path).unwrap();
            let tx = conn.transaction().unwrap();
            tx.execute_batch(MIGRATION_1).unwrap();
            tx.execute_batch(MIGRATION_2).unwrap();
            tx.pragma_update(None, "user_version", 2).unwrap();
            tx.commit().unwrap();
            let photo = insert_item(&conn, "a.jpg", "image", 1);
            let video = insert_item(&conn, "b.mp4", "video", 1);
            let with_face = insert_item(&conn, "c.mp4", "video", 1);
            let failed = insert_item(&conn, "d.mp4", "video", 2);
            conn.execute(
                "INSERT INTO faces (item_id, x, y, w, h, score, landmarks, embedding) VALUES (?1, 0, 0, 1, 1, 1, x'', x'')",
                [with_face],
            )
            .unwrap();
            (photo, video, with_face, failed)
        };
        let db = Db::open(&path).unwrap();
        let conn = db.conn();
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        let state = |id: i64| -> i64 { conn.query_row("SELECT faces_state FROM items WHERE id = ?1", [id], |r| r.get(0)).unwrap() };
        assert_eq!(state(photo), 1, "las fotos ya analizadas no se tocan");
        assert_eq!(state(video), 0, "el video que se saltó vuelve a la cola");
        assert_eq!(state(failed_video), 0);
        assert_eq!(state(video_with_face), 1, "un video con caras ya se analizó");
        let frame: Option<i64> = conn.query_row("SELECT frame_ms FROM faces", [], |r| r.get(0)).unwrap();
        assert_eq!(frame, None, "las caras existentes son de fotos");
    }

    #[test]
    fn faces_queue_serves_photos_before_videos_and_counts_both() {
        let db = Db::open_in_memory().unwrap();
        let ids: Vec<i64> = {
            let conn = db.conn();
            vec![
                insert_item(&conn, "1.mp4", "video", 0),
                insert_item(&conn, "2.jpg", "image", 0),
                insert_item(&conn, "3.mp4", "video", 0),
                insert_item(&conn, "4.arw", "raw", 0),
                insert_item(&conn, "5.jpg", "image", 1),
            ]
        };
        let order: Vec<i64> = db.items_by_faces_state(0, 10).unwrap().iter().map(|w| w.id).collect();
        assert_eq!(order, vec![ids[1], ids[3], ids[0], ids[2]]);
        let first: Vec<i64> = db.items_by_faces_state(0, 1).unwrap().iter().map(|w| w.id).collect();
        assert_eq!(first, vec![ids[1]]);
        assert_eq!(db.faces_progress().unwrap(), (4, 1), "los videos pendientes cuentan");
        let thumbs: Vec<i64> = db.items_by_thumb_state(0, 10).unwrap().iter().map(|w| w.id).collect();
        assert_eq!(thumbs, ids, "las miniaturas siguen por id");
    }

    #[test]
    fn clone_queries_use_their_indexes() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("a.db")).unwrap();
        let conn = db.conn();
        let plan = |sql: &str| -> String {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let rows = stmt.query_map([], |r| r.get::<_, String>(3)).unwrap();
            rows.map(|r| r.unwrap()).collect::<Vec<_>>().join(" | ")
        };
        let p = plan("SELECT i.id FROM excluded e JOIN items i ON i.batch_id = e.batch_id AND i.original_path = e.keeper WHERE e.batch_id = 1 AND e.reason = 'raw_twin'");
        assert!(p.contains("items_batch_original"), "{p}");
        assert!(p.contains("excluded_batch_reason"), "{p}");
        let p = plan("SELECT 1 FROM ops WHERE src = 'x'");
        assert!(p.contains("ops_src"), "{p}");
        // La salvaguarda de cada eliminación (`release::check_deletable`).
        let p = plan("SELECT json_extract(data, '$.staging') FROM ops WHERE batch_id = 5 AND kind = 'stage' AND state = 'done' AND dst = 'x'");
        assert!(p.contains("ops_batch_kind_dst") && p.contains("dst=?"), "{p}");
        // "¿Ya se eliminó?" por cada archivo preparado (`release_pending`, `staged_files`).
        let p = plan("SELECT o.id FROM ops o WHERE o.batch_id = 5 AND o.kind = 'stage' AND NOT EXISTS (SELECT 1 FROM ops d WHERE d.batch_id = o.batch_id AND d.kind = 'delete' AND d.state = 'done' AND d.src = o.dst)");
        assert!(p.contains("ops_batch_kind_src (batch_id=? AND kind=? AND src=?)"), "{p}");
    }

    #[test]
    fn refuses_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1).unwrap();
        }
        assert!(matches!(Db::open(&path), Err(Error::Invalid(_))));
    }

    #[test]
    fn capture_round_trip_and_strict_parse() {
        let dt = DateTime::new(2019, 3, 12, 18, 42, 7).unwrap();
        assert_eq!(fmt_capture(&dt), "2019-03-12 18:42:07");
        assert_eq!(parse_capture("2019-03-12 18:42:07"), Some(dt));
        assert_eq!(parse_capture("2019-03-12T18:42:07"), Some(dt));
        assert_eq!(parse_capture("2019-02-30 00:00:00"), None);
        assert_eq!(parse_capture("2019-3-12 18:42:07"), None);
        assert_eq!(parse_capture("2019-03-12 18:42:0x"), None);
        assert_eq!(parse_capture("+019-03-12 18:42:07"), None);
    }

    #[test]
    fn rel_stem_strips_only_the_name_extension() {
        assert_eq!(rel_stem("2019/03/2019-03-12 18.42.07.arw"), "2019/03/2019-03-12 18.42.07");
        assert_eq!(rel_stem("Sin fecha/sin.extension/archivo"), "Sin fecha/sin.extension/archivo");
        assert_eq!(rel_stem("a.b/c.acervo.xmp"), "a.b/c.acervo");
        assert_eq!(rel_stem(".oculto"), ".oculto");
    }

    #[test]
    fn enum_strings_round_trip() {
        for k in [MediaKind::Image, MediaKind::Raw, MediaKind::Video] {
            assert_eq!(kind_from_str(kind_str(k)), Some(k));
        }
        for c in [Category::Dated, Category::Screenshot, Category::Undated] {
            assert_eq!(category_from_str(category_str(c)), Some(c));
        }
        for d in [
            DateSource::Exif,
            DateSource::ExifDigitized,
            DateSource::Video,
            DateSource::SonyXml,
            DateSource::FileName,
            DateSource::FileNameAndMtime,
            DateSource::FileNameDateOnly,
            DateSource::Manual,
        ] {
            assert_eq!(date_source_from_str(date_source_str(d)), Some(d));
            // Coincide con la serialización serde que ve la interfaz.
            assert_eq!(serde_json::to_string(&d).unwrap(), format!("\"{}\"", date_source_str(d)));
        }
        for k in [
            CompanionKind::SonyXml,
            CompanionKind::Thm,
            CompanionKind::Aae,
            CompanionKind::Xmp,
            CompanionKind::Srt,
            CompanionKind::LiveVideo,
        ] {
            assert_eq!(companion_from_str(companion_str(k)), Some(k));
            assert_eq!(serde_json::to_string(&k).unwrap(), format!("\"{}\"", companion_str(k)));
        }
        for k in [VersionKind::Raw, VersionKind::CameraJpeg, VersionKind::Export, VersionKind::Resized, VersionKind::Enhanced] {
            assert_eq!(version_from_str(version_str(k)), Some(k));
            assert_eq!(serde_json::to_string(&k).unwrap(), format!("\"{}\"", version_str(k)));
        }
        for m in [ImportMode::Copy, ImportMode::Move] {
            assert_eq!(mode_from_str(mode_str(m)), Some(m));
        }
        for r in [
            ExclusionReason::Duplicate,
            ExclusionReason::AlreadyInLibrary,
            ExclusionReason::RawTwin,
            ExclusionReason::NearDuplicateDiscarded,
            ExclusionReason::Export,
            ExclusionReason::Resized,
            ExclusionReason::RawDiscarded,
            ExclusionReason::CompanionOfExcluded,
            ExclusionReason::ExcludedFolder,
        ] {
            assert_eq!(serde_json::to_string(&r).unwrap(), format!("\"{}\"", reason_str(r)));
        }
    }

    #[test]
    fn now_iso_has_the_expected_shape() {
        let s = now_iso();
        assert_eq!(s.len(), 20);
        assert!(s.ends_with('Z'));
        assert!(parse_capture(&s[..19]).is_some());
    }
}
