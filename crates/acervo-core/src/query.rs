//! Consultas de la biblioteca: filtros, línea de tiempo, facetas, detalle y edición de
//! metadatos. Todo SQL es parametrizado: ningún valor del usuario se concatena.

use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::{
    blob_hash, category_from_str, companion_from_str, date_source_from_str, kind_from_str,
    version_from_str, Error, Result,
};
use crate::execute::Problem;
use crate::library::Library;
use crate::model::{Category, CompanionKind, DateSource, MediaKind, VersionKind};

/// Máximo de ítems por página.
pub const MAX_LIMIT: u32 = 1000;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaQuery {
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub kinds: Option<Vec<String>>,
    pub categories: Option<Vec<String>>,
    pub cameras: Option<Vec<String>>,
    pub tag_ids: Option<Vec<i64>>,
    pub person_ids: Option<Vec<i64>>,
    pub country: Option<String>,
    pub city: Option<String>,
    pub min_rating: Option<i64>,
    pub favorite: Option<bool>,
    pub has_gps: Option<bool>,
    pub text: Option<String>,
    pub sort: Option<String>,
    /// Una fila por familia de versiones: la del maestro (ADR-0016).
    pub group_versions: Option<bool>,
    #[serde(default)]
    pub offset: u32,
    #[serde(default)]
    pub limit: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemSummary {
    pub id: i64,
    pub kind: String,
    pub hash: String,
    pub capture: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub orientation: Option<u16>,
    pub rating: u8,
    pub favorite: bool,
    pub duration_ms: Option<u64>,
    pub name: String,
    pub family_id: Option<i64>,
    /// Versiones de la familia en la biblioteca (1 si no tiene familia).
    pub version_count: u64,
    pub version_kind: Option<VersionKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VersionRef {
    pub id: i64,
    pub kind: Option<VersionKind>,
    pub name: String,
    pub master: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    pub total: u64,
    pub items: Vec<ItemSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthBucket {
    pub year: i32,
    pub month: u8,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Facet {
    pub value: String,
    pub label: String,
    pub count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Facets {
    pub cameras: Vec<Facet>,
    pub tags: Vec<Facet>,
    pub people: Vec<Facet>,
    pub countries: Vec<Facet>,
    pub cities: Vec<Facet>,
    pub years: Vec<Facet>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceBox {
    pub id: i64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub person_id: Option<i64>,
    pub person_name: Option<String>,
    pub suggested: bool,
    /// Instante del fotograma si la cara es de un video (la caja es relativa a ese fotograma).
    pub frame_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Companion {
    pub rel_path: String,
    pub kind: CompanionKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TagRef {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemDetail {
    #[serde(flatten)]
    pub summary: ItemSummary,
    pub rel_path: String,
    pub abs_path: String,
    pub format: String,
    pub size: u64,
    pub category: Category,
    pub date_source: Option<DateSource>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub iso: Option<u32>,
    pub exposure: Option<String>,
    pub f_number: Option<f64>,
    pub focal_mm: Option<f64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub description: String,
    pub tags: Vec<TagRef>,
    pub faces: Vec<FaceBox>,
    pub companions: Vec<Companion>,
    pub original_path: String,
    pub imported_at: String,
    pub playable: bool,
    /// Todas las versiones de la familia, el maestro primero (vacío si no tiene familia).
    pub versions: Vec<VersionRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemPatch {
    pub rating: Option<i64>,
    pub favorite: Option<bool>,
    pub description: Option<String>,
    pub add_tags: Option<Vec<String>>,
    pub remove_tag_ids: Option<Vec<i64>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TagCount {
    pub id: i64,
    pub name: String,
    pub count: u64,
}

/// Cámara como la ve el usuario: el modelo, precedido de la marca si el modelo no la trae.
pub const CAMERA_EXPR: &str = "(CASE
    WHEN model IS NULL OR TRIM(model) = '' THEN NULLIF(TRIM(COALESCE(make, '')), '')
    WHEN make IS NULL OR TRIM(make) = '' THEN TRIM(model)
    WHEN LOWER(TRIM(model)) LIKE LOWER(TRIM(make)) || '%' THEN TRIM(model)
    ELSE TRIM(make) || ' ' || TRIM(model) END)";

/// Formatos que `<video>` de WebView2 reproduce.
const PLAYABLE: &[&str] = &["mp4", "m4v", "mov", "webm"];

/// Valida `AAAA-MM-DD`.
fn valid_day(s: &str) -> Result<()> {
    let ok = s.len() == 10
        && crate::db::parse_capture(&format!("{s} 00:00:00")).is_some();
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!("fecha inválida: {s} (se espera AAAA-MM-DD)")))
    }
}

/// Escapa `%`, `_` y `\` para `LIKE ... ESCAPE '\'`.
fn like_pattern(word: &str) -> String {
    let mut out = String::from("%");
    for c in word.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

fn in_list(column: &str, n: usize) -> String {
    format!("{column} IN ({})", vec!["?"; n].join(", "))
}

/// Construye `WHERE ...` y sus parámetros a partir de los filtros.
pub fn build_where(q: &MediaQuery) -> Result<(String, Vec<Value>)> {
    let mut conds: Vec<String> = vec!["items.pending = 0".into()];
    let mut args: Vec<Value> = Vec::new();
    if let Some(d) = &q.date_from {
        valid_day(d)?;
        conds.push("items.capture >= ?".into());
        args.push(Value::Text(format!("{d} 00:00:00")));
    }
    if let Some(d) = &q.date_to {
        valid_day(d)?;
        conds.push("items.capture <= ?".into());
        args.push(Value::Text(format!("{d} 23:59:59")));
    }
    if let Some(kinds) = q.kinds.as_ref().filter(|v| !v.is_empty()) {
        for k in kinds {
            if kind_from_str(k).is_none() {
                return Err(Error::Invalid(format!("tipo desconocido: {k}")));
            }
        }
        conds.push(in_list("items.kind", kinds.len()));
        args.extend(kinds.iter().map(|k| Value::Text(k.clone())));
    }
    if let Some(cats) = q.categories.as_ref().filter(|v| !v.is_empty()) {
        for c in cats {
            if category_from_str(c).is_none() {
                return Err(Error::Invalid(format!("categoría desconocida: {c}")));
            }
        }
        conds.push(in_list("items.category", cats.len()));
        args.extend(cats.iter().map(|c| Value::Text(c.clone())));
    }
    if let Some(cams) = q.cameras.as_ref().filter(|v| !v.is_empty()) {
        conds.push(in_list(CAMERA_EXPR, cams.len()));
        args.extend(cams.iter().map(|c| Value::Text(c.clone())));
    }
    for t in q.tag_ids.iter().flatten() {
        conds.push("EXISTS (SELECT 1 FROM item_tags it WHERE it.item_id = items.id AND it.tag_id = ?)".into());
        args.push(Value::Integer(*t));
    }
    for p in q.person_ids.iter().flatten() {
        conds.push("EXISTS (SELECT 1 FROM faces f WHERE f.item_id = items.id AND f.person_id = ?)".into());
        args.push(Value::Integer(*p));
    }
    if let Some(c) = q.country.as_ref().filter(|s| !s.is_empty()) {
        conds.push("items.country = ?".into());
        args.push(Value::Text(c.clone()));
    }
    if let Some(c) = q.city.as_ref().filter(|s| !s.is_empty()) {
        conds.push("items.city = ?".into());
        args.push(Value::Text(c.clone()));
    }
    if let Some(r) = q.min_rating {
        if !(0..=5).contains(&r) {
            return Err(Error::Invalid(format!("calificación fuera de rango: {r}")));
        }
        conds.push("items.rating >= ?".into());
        args.push(Value::Integer(r));
    }
    if let Some(f) = q.favorite {
        conds.push("items.favorite = ?".into());
        args.push(Value::Integer(f as i64));
    }
    if q.group_versions == Some(true) {
        // Representante de la familia: el maestro, o el de menor id si el maestro no está.
        conds.push(
            "(items.family_id IS NULL OR items.id = (SELECT m.id FROM items m
               WHERE m.family_id = items.family_id AND m.pending = 0
               ORDER BY m.is_master DESC, m.id LIMIT 1))"
                .into(),
        );
    }
    if let Some(g) = q.has_gps {
        conds.push(if g { "items.lat IS NOT NULL" } else { "items.lat IS NULL" }.into());
    }
    if let Some(text) = &q.text {
        for word in text.split_whitespace().take(10) {
            conds.push(
                "(items.rel_path LIKE ?1 ESCAPE '\\' OR items.original_path LIKE ?1 ESCAPE '\\'
                  OR items.description LIKE ?1 ESCAPE '\\' OR items.city LIKE ?1 ESCAPE '\\'
                  OR items.country LIKE ?1 ESCAPE '\\'
                  OR EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id = it.tag_id
                             WHERE it.item_id = items.id AND t.name LIKE ?1 ESCAPE '\\')
                  OR EXISTS (SELECT 1 FROM faces f JOIN people p ON p.id = f.person_id
                             WHERE f.item_id = items.id AND p.name LIKE ?1 ESCAPE '\\'))"
                    .into(),
            );
            args.push(Value::Text(like_pattern(word)));
        }
    }
    // Los `?1` del texto se numeran por condición: se renumeran todos en orden.
    let mut sql = String::new();
    let mut n = 0;
    for (i, c) in conds.iter().enumerate() {
        if i > 0 {
            sql.push_str(" AND ");
        }
        if c.contains("?1") {
            n += 1;
            sql.push_str(&c.replace("?1", &format!("?{n}")));
        } else {
            let mut piece = String::new();
            for ch in c.chars() {
                if ch == '?' {
                    n += 1;
                    piece.push_str(&format!("?{n}"));
                } else {
                    piece.push(ch);
                }
            }
            sql.push_str(&piece);
        }
    }
    Ok((sql, args))
}

fn order_by(sort: Option<&str>) -> Result<&'static str> {
    Ok(match sort.unwrap_or("date_desc") {
        "date_desc" => "items.capture IS NULL, items.capture DESC, items.rel_path DESC",
        "date_asc" => "items.capture IS NULL, items.capture ASC, items.rel_path ASC",
        "added_desc" => "items.id DESC",
        other => return Err(Error::Invalid(format!("orden desconocido: {other}"))),
    })
}

fn name_of(rel: &str) -> String {
    rel.rsplit('/').next().unwrap_or(rel).to_string()
}

fn summary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ItemSummary> {
    let rel: String = r.get(10)?;
    Ok(ItemSummary {
        id: r.get(0)?,
        kind: r.get(1)?,
        hash: blob_hash(r.get(2)?).to_hex(),
        capture: r.get(3)?,
        width: r.get(4)?,
        height: r.get(5)?,
        orientation: r.get(6)?,
        rating: r.get::<_, i64>(7)?.clamp(0, 5) as u8,
        favorite: r.get::<_, i64>(8)? != 0,
        duration_ms: r.get::<_, Option<i64>>(9)?.map(|v| v as u64),
        name: name_of(&rel),
        family_id: r.get(11)?,
        version_count: r.get::<_, i64>(12)? as u64,
        version_kind: r.get::<_, Option<String>>(13)?.as_deref().and_then(version_from_str),
    })
}

const SUMMARY_COLS: &str = "items.id, items.kind, items.hash, items.capture, items.width, items.height,
    items.orientation, items.rating, items.favorite, items.duration_ms, items.rel_path, items.family_id,
    (CASE WHEN items.family_id IS NULL THEN 1 ELSE
        (SELECT COUNT(*) FROM items v WHERE v.family_id = items.family_id AND v.pending = 0) END),
    items.version_kind";

/// Página de ítems que cumplen los filtros, con el total.
pub fn query_items(lib: &Library, q: &MediaQuery) -> Result<QueryResult> {
    let (cond, mut args) = build_where(q)?;
    let order = order_by(q.sort.as_deref())?;
    let limit = q.limit.clamp(1, MAX_LIMIT);
    let conn = lib.db().conn();
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM items WHERE {cond}"),
        params_from_iter(args.iter()),
        |r| r.get(0),
    )?;
    let n = args.len();
    args.push(Value::Integer(limit as i64));
    args.push(Value::Integer(q.offset as i64));
    let mut stmt = conn.prepare(&format!(
        "SELECT {SUMMARY_COLS} FROM items WHERE {cond} ORDER BY {order} LIMIT ?{} OFFSET ?{}",
        n + 1,
        n + 2
    ))?;
    let items = stmt.query_map(params_from_iter(args.iter()), summary_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(QueryResult { total: total as u64, items })
}

/// Cantidad por mes de los ítems con fecha que cumplen los filtros, en el mismo sentido que la
/// consulta (`date_asc` del más antiguo al más reciente; el resto al revés), para que la
/// cuadrícula y la línea de tiempo coincidan. Ignora `offset` y `limit`.
pub fn timeline(lib: &Library, q: &MediaQuery) -> Result<Vec<MonthBucket>> {
    let (cond, args) = build_where(q)?;
    order_by(q.sort.as_deref())?;
    let dir = if q.sort.as_deref() == Some("date_asc") { "ASC" } else { "DESC" };
    let conn = lib.db().conn();
    let mut stmt = conn.prepare(&format!(
        "SELECT CAST(substr(capture, 1, 4) AS INTEGER) AS y, CAST(substr(capture, 6, 2) AS INTEGER) AS m, COUNT(*)
         FROM items WHERE {cond} AND items.capture IS NOT NULL GROUP BY y, m ORDER BY y {dir}, m {dir}"
    ))?;
    let rows = stmt.query_map(params_from_iter(args.iter()), |r| {
        Ok(MonthBucket { year: r.get(0)?, month: r.get::<_, i64>(1)? as u8, count: r.get::<_, i64>(2)? as u64 })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn facet_rows(conn: &rusqlite::Connection, sql: &str) -> Result<Vec<Facet>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| {
        Ok(Facet { value: r.get(0)?, label: r.get(1)?, count: r.get::<_, i64>(2)? as u64 })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Valores disponibles para cada filtro, con su cantidad de ítems.
pub fn facets(lib: &Library) -> Result<Facets> {
    let conn = lib.db().conn();
    Ok(Facets {
        cameras: facet_rows(
            &conn,
            &format!(
                "SELECT {CAMERA_EXPR} AS c, {CAMERA_EXPR}, COUNT(*) FROM items
                 WHERE pending = 0 AND {CAMERA_EXPR} IS NOT NULL GROUP BY c ORDER BY COUNT(*) DESC, c"
            ),
        )?,
        tags: facet_rows(
            &conn,
            "SELECT CAST(t.id AS TEXT), t.name, COUNT(*) FROM tags t
             JOIN item_tags it ON it.tag_id = t.id JOIN items i ON i.id = it.item_id AND i.pending = 0
             GROUP BY t.id ORDER BY COUNT(*) DESC, t.name COLLATE NOCASE",
        )?,
        people: facet_rows(
            &conn,
            "SELECT CAST(p.id AS TEXT), p.name, COUNT(DISTINCT f.item_id) FROM people p
             JOIN faces f ON f.person_id = p.id JOIN items i ON i.id = f.item_id AND i.pending = 0
             GROUP BY p.id ORDER BY COUNT(DISTINCT f.item_id) DESC, p.name COLLATE NOCASE",
        )?,
        countries: facet_rows(
            &conn,
            "SELECT country, country, COUNT(*) FROM items WHERE pending = 0 AND country IS NOT NULL
             GROUP BY country ORDER BY COUNT(*) DESC, country",
        )?,
        cities: facet_rows(
            &conn,
            "SELECT city, city || ', ' || COALESCE(country, ''), COUNT(*) FROM items
             WHERE pending = 0 AND city IS NOT NULL GROUP BY city, country ORDER BY COUNT(*) DESC, city",
        )?,
        years: facet_rows(
            &conn,
            "SELECT substr(capture, 1, 4), substr(capture, 1, 4), COUNT(*) FROM items
             WHERE pending = 0 AND capture IS NOT NULL GROUP BY 1 ORDER BY 1 DESC",
        )?,
    })
}

/// Detalle completo de un ítem.
pub fn item_detail(lib: &Library, id: i64) -> Result<ItemDetail> {
    let conn = lib.db().conn();
    let detail = conn
        .query_row(
            &format!(
                "SELECT {SUMMARY_COLS}, items.format, items.size, items.category, items.date_source,
                        items.make, items.model, items.lens, items.iso, items.exposure, items.f_number,
                        items.focal_mm, items.lat, items.lon, items.city, items.country, items.description,
                        items.original_path, items.added_at
                 FROM items WHERE items.id = ?1 AND items.pending = 0"
            ),
            [id],
            |r| {
                let summary = summary_row(r)?;
                let rel: String = r.get(10)?;
                let format: String = r.get(14)?;
                let playable = summary.kind == "video" && PLAYABLE.contains(&format.as_str());
                Ok(ItemDetail {
                    abs_path: lib.abs(&rel).display().to_string(),
                    rel_path: rel,
                    playable,
                    format,
                    size: r.get::<_, i64>(15)? as u64,
                    category: category_from_str(&r.get::<_, String>(16)?).unwrap_or(Category::Undated),
                    date_source: r.get::<_, Option<String>>(17)?.as_deref().and_then(date_source_from_str),
                    make: r.get(18)?,
                    model: r.get(19)?,
                    lens: r.get(20)?,
                    iso: r.get(21)?,
                    exposure: r.get(22)?,
                    f_number: r.get(23)?,
                    focal_mm: r.get(24)?,
                    lat: r.get(25)?,
                    lon: r.get(26)?,
                    city: r.get(27)?,
                    country: r.get(28)?,
                    description: r.get(29)?,
                    original_path: r.get(30)?,
                    imported_at: r.get(31)?,
                    summary,
                    tags: Vec::new(),
                    faces: Vec::new(),
                    companions: Vec::new(),
                    versions: Vec::new(),
                })
            },
        )
        .optional()?;
    let mut detail = detail.ok_or_else(|| Error::Invalid(format!("no existe el ítem {id}")))?;
    {
        let mut stmt = conn.prepare(
            "SELECT t.id, t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id
             WHERE it.item_id = ?1 ORDER BY t.name COLLATE NOCASE",
        )?;
        detail.tags = stmt
            .query_map([id], |r| Ok(TagRef { id: r.get(0)?, name: r.get(1)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
    }
    {
        let mut stmt = conn.prepare(
            "SELECT f.id, f.x, f.y, f.w, f.h, f.person_id, COALESCE(p.name, s.name), f.person_id IS NULL AND s.id IS NOT NULL,
                    f.frame_ms
             FROM faces f LEFT JOIN people p ON p.id = f.person_id
             LEFT JOIN people s ON s.id = f.suggested_person_id
             WHERE f.item_id = ?1 AND f.dismissed = 0 ORDER BY f.frame_ms, f.x",
        )?;
        detail.faces = stmt
            .query_map([id], |r| {
                Ok(FaceBox {
                    id: r.get(0)?,
                    x: r.get(1)?,
                    y: r.get(2)?,
                    w: r.get(3)?,
                    h: r.get(4)?,
                    person_id: r.get(5)?,
                    person_name: r.get(6)?,
                    suggested: r.get::<_, i64>(7)? != 0,
                    frame_ms: r.get::<_, Option<i64>>(8)?.map(|v| v.max(0) as u64),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
    }
    if let Some(fid) = detail.summary.family_id {
        let mut stmt = conn.prepare(
            "SELECT id, version_kind, rel_path, is_master FROM items
             WHERE family_id = ?1 AND pending = 0 ORDER BY is_master DESC, id",
        )?;
        detail.versions = stmt
            .query_map([fid], |r| {
                Ok(VersionRef {
                    id: r.get(0)?,
                    kind: r.get::<_, Option<String>>(1)?.as_deref().and_then(version_from_str),
                    name: name_of(&r.get::<_, String>(2)?),
                    master: r.get::<_, i64>(3)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
    }
    {
        let mut stmt = conn.prepare("SELECT rel_path, kind FROM companions WHERE item_id = ?1 AND pending = 0 ORDER BY rel_path")?;
        detail.companions = stmt
            .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .filter_map(|row| match row {
                Ok((rel, k)) => companion_from_str(&k).map(|kind| Ok(Companion { rel_path: rel, kind })),
                Err(e) => Some(Err(e)),
            })
            .collect::<rusqlite::Result<Vec<_>>>()?;
    }
    Ok(detail)
}

fn clean_tag(name: &str) -> Result<String> {
    let t = name.trim();
    if t.is_empty() {
        return Err(Error::Invalid("la etiqueta no puede estar vacía".into()));
    }
    if t.chars().count() > 100 {
        return Err(Error::Invalid("la etiqueta es demasiado larga (máximo 100 caracteres)".into()));
    }
    Ok(t.to_string())
}

/// Aplica un cambio a varios ítems en una transacción y luego reescribe sus `.xmp`.
/// Devuelve los problemas al escribir los `.xmp` (la base ya quedó actualizada).
pub fn update_items(lib: &Library, ids: &[i64], patch: &ItemPatch) -> Result<Vec<Problem>> {
    if let Some(r) = patch.rating {
        if !(0..=5).contains(&r) {
            return Err(Error::Invalid(format!("calificación fuera de rango: {r}")));
        }
    }
    if let Some(d) = &patch.description {
        if d.chars().count() > 10_000 {
            return Err(Error::Invalid("la descripción es demasiado larga".into()));
        }
    }
    let add: Vec<String> = patch.add_tags.iter().flatten().map(|t| clean_tag(t)).collect::<Result<_>>()?;
    {
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        for id in ids {
            let exists: Option<i64> =
                tx.query_row("SELECT id FROM items WHERE id = ?1 AND pending = 0", [id], |r| r.get(0)).optional()?;
            if exists.is_none() {
                return Err(Error::Invalid(format!("no existe el ítem {id}")));
            }
            if let Some(r) = patch.rating {
                tx.execute("UPDATE items SET rating = ?1 WHERE id = ?2", params![r, id])?;
            }
            if let Some(f) = patch.favorite {
                tx.execute("UPDATE items SET favorite = ?1 WHERE id = ?2", params![f as i64, id])?;
            }
            if let Some(d) = &patch.description {
                tx.execute("UPDATE items SET description = ?1 WHERE id = ?2", params![d.trim(), id])?;
            }
            for t in &add {
                tx.execute("INSERT OR IGNORE INTO tags (name) VALUES (?1)", [t])?;
                tx.execute(
                    "INSERT OR IGNORE INTO item_tags (item_id, tag_id) SELECT ?1, id FROM tags WHERE name = ?2",
                    params![id, t],
                )?;
            }
            for t in patch.remove_tag_ids.iter().flatten() {
                tx.execute("DELETE FROM item_tags WHERE item_id = ?1 AND tag_id = ?2", params![id, t])?;
            }
        }
        // Etiquetas que quedaron sin uso se eliminan.
        tx.execute("DELETE FROM tags WHERE id NOT IN (SELECT tag_id FROM item_tags)", [])?;
        tx.commit()?;
    }
    Ok(crate::xmp::write_sidecars(lib, ids))
}

pub fn tags_list(lib: &Library) -> Result<Vec<TagCount>> {
    let conn = lib.db().conn();
    let mut stmt = conn.prepare(
        "SELECT t.id, t.name, COUNT(it.item_id) FROM tags t LEFT JOIN item_tags it ON it.tag_id = t.id
         GROUP BY t.id ORDER BY t.name COLLATE NOCASE",
    )?;
    let rows = stmt.query_map([], |r| Ok(TagCount { id: r.get(0)?, name: r.get(1)?, count: r.get::<_, i64>(2)? as u64 }))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn items_with_tag(lib: &Library, id: i64) -> Result<Vec<i64>> {
    let conn = lib.db().conn();
    let mut stmt = conn.prepare("SELECT item_id FROM item_tags WHERE tag_id = ?1 ORDER BY item_id")?;
    let rows = stmt.query_map([id], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
}

/// Renombra una etiqueta. Si ya existe otra con ese nombre, se fusionan.
pub fn tag_rename(lib: &Library, id: i64, name: &str) -> Result<Vec<Problem>> {
    let name = clean_tag(name)?;
    let items = items_with_tag(lib, id)?;
    {
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        let other: Option<i64> = tx
            .query_row("SELECT id FROM tags WHERE name = ?1 AND id != ?2", params![name, id], |r| r.get(0))
            .optional()?;
        match other {
            Some(o) => {
                tx.execute(
                    "INSERT OR IGNORE INTO item_tags (item_id, tag_id) SELECT item_id, ?1 FROM item_tags WHERE tag_id = ?2",
                    params![o, id],
                )?;
                tx.execute("DELETE FROM tags WHERE id = ?1", [id])?;
            }
            None => {
                if tx.execute("UPDATE tags SET name = ?1 WHERE id = ?2", params![name, id])? == 0 {
                    return Err(Error::Invalid(format!("no existe la etiqueta {id}")));
                }
            }
        }
        tx.commit()?;
    }
    Ok(crate::xmp::write_sidecars(lib, &items))
}

pub fn tag_delete(lib: &Library, id: i64) -> Result<Vec<Problem>> {
    let items = items_with_tag(lib, id)?;
    lib.db().conn().execute("DELETE FROM tags WHERE id = ?1", [id])?;
    Ok(crate::xmp::write_sidecars(lib, &items))
}

/// Tipo de medio de un ítem, para los protocolos de la interfaz.
pub fn item_kind(lib: &Library, id: i64) -> Result<Option<(String, MediaKind)>> {
    Ok(lib
        .db()
        .conn()
        .query_row("SELECT rel_path, kind FROM items WHERE id = ?1 AND pending = 0", [id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .optional()?
        .map(|(rel, k)| (rel, kind_from_str(&k).unwrap_or(MediaKind::Image))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_pattern_escapes_wildcards() {
        assert_eq!(like_pattern("50%_a\\b"), "%50\\%\\_a\\\\b%");
    }

    #[test]
    fn placeholders_are_renumbered_in_order() {
        let q = MediaQuery {
            kinds: Some(vec!["image".into(), "raw".into()]),
            text: Some("playa sol".into()),
            min_rating: Some(2),
            ..Default::default()
        };
        let (sql, args) = build_where(&q).unwrap();
        assert_eq!(args.len(), 5);
        for i in 1..=5 {
            assert!(sql.contains(&format!("?{i}")), "{sql}");
        }
        assert!(!sql.contains("?6"));
    }

    #[test]
    fn invalid_filters_are_rejected() {
        for q in [
            MediaQuery { date_from: Some("2019-13-01".into()), ..Default::default() },
            MediaQuery { date_to: Some("ayer".into()), ..Default::default() },
            MediaQuery { kinds: Some(vec!["audio".into()]), ..Default::default() },
            MediaQuery { categories: Some(vec!["x".into()]), ..Default::default() },
            MediaQuery { min_rating: Some(6), ..Default::default() },
        ] {
            assert!(build_where(&q).is_err(), "{q:?}");
        }
        assert!(order_by(Some("1; DROP TABLE items")).is_err());
    }
}
