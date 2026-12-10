//! Sidecar XMP file (ADR-0008). Acervo never writes inside a photo or a video: the user's
//! metadata goes to the database and to `<stem>.xmp`, which Lightroom, darktable and
//! digiKam read. An `.xmp` that Acervo did not write (without `acervo:Owner="Acervo"`) is not touched: in
//! that case `<stem>.acervo.xmp` is written.

use std::path::{Path, PathBuf};

use rusqlite::{params, OptionalExtension};

use crate::db::{date_source_from_str, parse_capture, Error, Result};
use crate::library::Library;
use crate::model::{DateSource, DateTime};

/// Ownership mark that identifies the XMPs written by Acervo.
pub const OWNER_ATTR: &str = "acervo:Owner=\"Acervo\"";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidecarData {
    pub rating: u8,
    pub description: String,
    pub tags: Vec<String>,
    pub people: Vec<String>,
    /// Date set or adjusted by the user (goes to `exif:DateTimeOriginal`).
    pub date: Option<DateTime>,
    pub city: Option<String>,
    pub country: Option<String>,
}

/// Escapes text for XML content and attributes.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Control characters not allowed in XML 1.0: they are omitted.
            c if (c as u32) < 0x20 && c != '\t' && c != '\n' && c != '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Inverse of [`escape`], plus numeric references.
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // The look-ahead is in bytes: `;` is ASCII, so the index found is a character boundary.
        let window = &rest.as_bytes()[..rest.len().min(12)];
        let Some(end) = window.iter().position(|&b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let decoded = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn bag(out: &mut String, tag: &str, kind: &str, values: &[String]) {
    if values.is_empty() {
        return;
    }
    out.push_str(&format!("   <{tag}>\n    <rdf:{kind}>\n"));
    for v in values {
        out.push_str(&format!("     <rdf:li>{}</rdf:li>\n", escape(v)));
    }
    out.push_str(&format!("    </rdf:{kind}>\n   </{tag}>\n"));
}

/// Full XMP for `data`.
pub fn render(data: &SidecarData) -> String {
    let mut attrs = format!("\n    {OWNER_ATTR}\n    xmp:Rating=\"{}\"", data.rating.min(5));
    if let Some(d) = data.date {
        let iso = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            d.year, d.month, d.day, d.hour, d.minute, d.second
        );
        attrs.push_str(&format!("\n    exif:DateTimeOriginal=\"{iso}\"\n    photoshop:DateCreated=\"{iso}\""));
    }
    if let Some(c) = &data.city {
        attrs.push_str(&format!("\n    photoshop:City=\"{}\"", escape(c)));
    }
    if let Some(c) = &data.country {
        attrs.push_str(&format!("\n    photoshop:Country=\"{}\"", escape(c)));
    }
    let mut body = String::new();
    if !data.description.is_empty() {
        body.push_str(&format!(
            "   <dc:description>\n    <rdf:Alt>\n     <rdf:li xml:lang=\"x-default\">{}</rdf:li>\n    </rdf:Alt>\n   </dc:description>\n",
            escape(&data.description)
        ));
    }
    bag(&mut body, "dc:subject", "Bag", &data.tags);
    bag(&mut body, "Iptc4xmpExt:PersonInImage", "Bag", &data.people);
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Acervo\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n\
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
    xmlns:exif=\"http://ns.adobe.com/exif/1.0/\"\n\
    xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\"\n\
    xmlns:Iptc4xmpExt=\"http://iptc.org/std/Iptc4xmpExt/2008-02-29/\"\n\
    xmlns:acervo=\"https://acervo.local/ns/1.0/\"{attrs}>\n{body}  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>\n"
    )
}

/// `true` if the XMP was written by Acervo: the owner attribute is on the start tag of its
/// `rdf:Description`, the only place Acervo writes it. A comment or a text value that repeats the
/// text does not count.
pub fn is_owned(xml: &str) -> bool {
    let mut visible = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(open) = rest.find("<!--") {
        visible.push_str(&rest[..open]);
        rest = match rest[open..].find("-->") {
            Some(close) => &rest[open + close + 3..],
            None => "",
        };
    }
    visible.push_str(rest);
    let Some(start) = visible.find("<rdf:Description") else { return false };
    let Some(end) = visible[start..].find('>') else { return false };
    visible[start..start + end].contains(OWNER_ATTR)
}

/// Value of a simple property as an attribute (`ns:Name="v"`) or as an element
/// (`<ns:Name>v</ns:Name>`).
fn simple(xml: &str, name: &str) -> Option<String> {
    let attr = format!("{name}=");
    let mut from = 0;
    while let Some(i) = xml[from..].find(&attr) {
        let at = from + i;
        // It must not be the end of another name (e.g. `xmp:Rating` inside `MicrosoftPhoto:xmp:Rating`).
        let ok_before = at == 0 || matches!(xml.as_bytes()[at - 1], b' ' | b'\n' | b'\r' | b'\t');
        let rest = &xml[at + attr.len()..];
        if ok_before {
            if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
                if let Some(end) = rest[1..].find(q) {
                    return Some(unescape(&rest[1..1 + end]));
                }
            }
        }
        from = at + attr.len();
    }
    let block = element(xml, name)?;
    if block.contains('<') {
        return None;
    }
    Some(unescape(block.trim()))
}

/// Content between `<name ...>` and `</name>`.
fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}");
    let mut from = 0;
    while let Some(i) = xml[from..].find(&open) {
        let at = from + i + open.len();
        let next = xml[at..].chars().next()?;
        if next == '>' || next.is_whitespace() || next == '/' {
            let gt = at + xml[at..].find('>')?;
            if xml[..gt].ends_with('/') {
                return Some("");
            }
            let close = format!("</{name}>");
            let end = gt + 1 + xml[gt + 1..].find(&close)?;
            return Some(&xml[gt + 1..end]);
        }
        from = at;
    }
    None
}

fn list_items(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = block;
    while let Some(i) = rest.find("<rdf:li") {
        rest = &rest[i + 7..];
        let Some(gt) = rest.find('>') else { break };
        if rest[..gt].ends_with('/') {
            rest = &rest[gt + 1..];
            continue;
        }
        let Some(end) = rest[gt + 1..].find("</rdf:li>") else { break };
        let v = unescape(rest[gt + 1..gt + 1 + end].trim());
        if !v.is_empty() {
            out.push(v);
        }
        rest = &rest[gt + 1 + end..];
    }
    out
}

/// Reads an XMP (own or from Lightroom/darktable/digiKam). It is tolerant: what it does not understand
/// it ignores.
pub fn parse(xml: &str) -> SidecarData {
    let rating = simple(xml, "xmp:Rating")
        .and_then(|r| r.trim().parse::<f64>().ok())
        .map(|r| r.clamp(0.0, 5.0) as u8)
        .unwrap_or(0);
    let description = element(xml, "dc:description").map(list_items).and_then(|v| v.into_iter().next()).unwrap_or_default();
    let tags = element(xml, "dc:subject").map(list_items).unwrap_or_default();
    let people = element(xml, "Iptc4xmpExt:PersonInImage").map(list_items).unwrap_or_default();
    let date = simple(xml, "exif:DateTimeOriginal")
        .or_else(|| simple(xml, "photoshop:DateCreated"))
        .and_then(|d| d.get(..19).and_then(parse_capture));
    SidecarData {
        rating,
        description,
        tags,
        people,
        date,
        city: simple(xml, "photoshop:City").filter(|s| !s.is_empty()),
        country: simple(xml, "photoshop:Country").filter(|s| !s.is_empty()),
    }
}

/// Candidate paths of a media file's XMP: `<stem>.xmp` and `<stem>.acervo.xmp`.
pub fn sidecar_paths(media: &Path) -> (PathBuf, PathBuf) {
    (media.with_extension("xmp"), media.with_extension("acervo.xmp"))
}

/// Current data of the item for its XMP.
pub fn sidecar_data(lib: &Library, item_id: i64) -> Result<(String, SidecarData)> {
    let row = lib
        .db()
        .conn()
        .query_row(
            "SELECT rel_path, rating, description, capture, date_source, city, country FROM items WHERE id = ?1",
            [item_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| Error::Invalid(format!("no existe el ítem {item_id}")))?;
    let (rel, rating, description, capture, source, city, country) = row;
    let tags = {
        let conn = lib.db().conn();
        let mut stmt = conn.prepare(
            "SELECT t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id
             WHERE it.item_id = ?1 ORDER BY t.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([item_id], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<String>>>()?
    };
    let manual = source.as_deref().and_then(date_source_from_str) == Some(DateSource::Manual);
    Ok((
        rel,
        SidecarData {
            rating: rating.clamp(0, 5) as u8,
            description,
            tags,
            people: lib.db().people_of_item(item_id)?,
            date: if manual { capture.as_deref().and_then(parse_capture) } else { None },
            city,
            country,
        },
    ))
}

/// Writes (or rewrites) the item's XMP atomically. Returns the path written.
pub fn write_sidecar(lib: &Library, item_id: i64) -> Result<PathBuf> {
    let (rel, data) = sidecar_data(lib, item_id)?;
    let media = lib.abs(&rel);
    let (main, alt) = sidecar_paths(&media);
    let target = match std::fs::read(&main) {
        Ok(bytes) if !is_owned(&String::from_utf8_lossy(&bytes)) => alt,
        Ok(_) => main,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => main,
        Err(e) => return Err(e.into()),
    };
    let tmp = target.with_extension("xmp.acervo-tmp");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(render(&data).as_bytes())?;
        f.sync_all()?;
    }
    // Replacing is only allowed over an own XMP (or a nonexistent one); a foreign one never
    // gets here because `alt` was chosen. It is checked again right before in case one appeared.
    if let Ok(bytes) = std::fs::read(&target) {
        if !is_owned(&String::from_utf8_lossy(&bytes)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Invalid(format!("{} no es de Acervo; no se reemplaza", target.display())));
        }
    }
    std::fs::rename(&tmp, &target)?;
    Ok(target)
}

/// Writes the XMP of several items and returns the problems without stopping.
pub fn write_sidecars(lib: &Library, ids: &[i64]) -> Vec<crate::execute::Problem> {
    let mut problems = Vec::new();
    for id in ids {
        if let Err(e) = write_sidecar(lib, *id) {
            problems.push(crate::execute::Problem { path: format!("ítem {id}"), error: e.to_string() });
        }
    }
    problems
}

/// Applies to the database the metadata of the library's `.xmp` files (rebuild after
/// losing the database): rating, description, tags and people. Returns how many items
/// were updated.
pub fn rebuild_from_sidecars(lib: &Library) -> Result<u64> {
    let items: Vec<(i64, String)> = {
        let conn = lib.db().conn();
        let mut stmt = conn.prepare("SELECT id, rel_path FROM items WHERE pending = 0")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut updated = 0;
    for (id, rel) in items {
        let (main, alt) = sidecar_paths(&lib.abs(&rel));
        let mut merged: Option<SidecarData> = None;
        for p in [main, alt] {
            if let Ok(xml) = std::fs::read_to_string(&p) {
                let d = parse(&xml);
                merged = Some(match merged {
                    None => d,
                    Some(mut m) => {
                        // Acervo's own (alt) wins on what it defines.
                        if d.rating > 0 {
                            m.rating = d.rating;
                        }
                        if !d.description.is_empty() {
                            m.description = d.description;
                        }
                        m.tags.extend(d.tags);
                        m.people.extend(d.people);
                        m
                    }
                });
            }
        }
        let Some(d) = merged else { continue };
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE items SET rating = ?1, description = CASE WHEN ?2 = '' THEN description ELSE ?2 END WHERE id = ?3",
            params![d.rating.min(5), d.description, id],
        )?;
        for t in &d.tags {
            tx.execute("INSERT OR IGNORE INTO tags (name) VALUES (?1)", [t])?;
            tx.execute(
                "INSERT OR IGNORE INTO item_tags (item_id, tag_id) SELECT ?1, id FROM tags WHERE name = ?2",
                params![id, t],
            )?;
        }
        for p in &d.people {
            tx.execute(
                "INSERT OR IGNORE INTO people (name, created_at) VALUES (?1, ?2)",
                params![p, crate::db::now_iso()],
            )?;
        }
        tx.commit()?;
        updated += 1;
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SidecarData {
        SidecarData {
            rating: 4,
            description: "Cumpleaños <de> \"Ana\" & 'Beto'".into(),
            tags: vec!["playa".into(), "verano & sol".into()],
            people: vec!["Ana".into(), "José Pérez".into()],
            date: DateTime::new(2019, 3, 12, 18, 42, 7),
            city: Some("Viña del Mar".into()),
            country: Some("Chile".into()),
        }
    }

    #[test]
    fn owner_mark_counts_only_on_the_description_start_tag() {
        let own = render(&sample());
        assert!(is_owned(&own));
        // A foreign file that repeats the mark in a comment, in a value or in another element.
        let spoofed_comment = format!("<!-- {OWNER_ATTR} --><x:xmpmeta><rdf:RDF><rdf:Description rdf:about=\"\"/></rdf:RDF></x:xmpmeta>");
        assert!(!is_owned(&spoofed_comment));
        let spoofed_value = "<x:xmpmeta><rdf:RDF><rdf:Description rdf:about=\"\"><dc:description>acervo:Owner=\"Acervo\"</dc:description></rdf:Description></rdf:RDF></x:xmpmeta>";
        assert!(!is_owned(spoofed_value));
        let spoofed_before = format!("<x:xmpmeta><rdf:RDF><rdf:Description rdf:about=\"\"><dc:creator>{OWNER_ATTR}</dc:creator></rdf:Description></rdf:RDF></x:xmpmeta>");
        assert!(!is_owned(&spoofed_before));
        assert!(!is_owned("no es xml"));
    }

    #[test]
    fn render_parse_round_trip_with_escaping() {
        let xml = render(&sample());
        assert!(is_owned(&xml));
        assert!(!xml.contains("<de>"), "el texto se escapa");
        assert!(xml.contains("&lt;de&gt;"));
        assert!(xml.contains("&amp; &apos;Beto&apos;"));
        assert_eq!(parse(&xml), sample());
    }

    #[test]
    fn render_without_optional_fields() {
        let d = SidecarData { rating: 0, ..Default::default() };
        let xml = render(&d);
        assert!(!xml.contains("dc:subject"));
        assert!(!xml.contains("DateTimeOriginal"));
        assert_eq!(parse(&xml), d);
    }

    #[test]
    fn rating_is_clamped_and_control_chars_dropped() {
        let xml = render(&SidecarData { rating: 9, description: "a\u{1}b".into(), ..Default::default() });
        let d = parse(&xml);
        assert_eq!(d.rating, 5);
        assert_eq!(d.description, "ab");
    }

    #[test]
    fn parses_lightroom_style_xmp() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
 <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    xmp:Rating="3" crs:Exposure2012="+0.50" exif:DateTimeOriginal="2020-01-02T03:04:05.123-03:00">
  <dc:subject><rdf:Bag><rdf:li>montaña</rdf:li><rdf:li>R&amp;R</rdf:li></rdf:Bag></dc:subject>
  <dc:description><rdf:Alt><rdf:li xml:lang="x-default">Hola &#233;l &#x41;</rdf:li></rdf:Alt></dc:description>
 </rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let d = parse(xml);
        assert!(!is_owned(xml));
        assert_eq!(d.rating, 3);
        assert_eq!(d.tags, vec!["montaña".to_string(), "R&R".to_string()]);
        assert_eq!(d.description, "Hola él A");
        assert_eq!(d.date, DateTime::new(2020, 1, 2, 3, 4, 5));
    }

    #[test]
    fn element_form_rating_and_prefixed_names_do_not_confuse() {
        let xml = "<rdf:Description MicrosoftPhoto:xmp:Rating=\"9\"><xmp:Rating>2</xmp:Rating></rdf:Description>";
        assert_eq!(parse(xml).rating, 2);
    }

    #[test]
    fn unescape_does_not_slice_inside_a_multibyte_character() {
        // An ampersand followed by 2-byte characters: the 12-byte look-ahead ends inside one.
        assert_eq!(unescape("&ééééééé"), "&ééééééé");
        assert_eq!(unescape("&éééééé;x"), "&éééééé;x");
        assert_eq!(unescape("a&€€€€€€€ &amp;"), "a&€€€€€€€ &");
        assert_eq!(unescape("&😀😀😀😀;&lt;"), "&😀😀😀😀;<");
    }

    #[test]
    fn unescape_handles_bad_entities_literally() {
        assert_eq!(unescape("a & b &zz; &#xZZ; &amp;"), "a & b &zz; &#xZZ; &");
        assert_eq!(unescape("&#128512;"), "\u{1F600}");
    }

    #[test]
    fn sidecar_paths_replace_the_extension() {
        let (a, b) = sidecar_paths(Path::new("C:/b/2019-03-12 18.42.07.arw"));
        assert_eq!(a, Path::new("C:/b/2019-03-12 18.42.07.xmp"));
        assert_eq!(b, Path::new("C:/b/2019-03-12 18.42.07.acervo.xmp"));
    }
}
