//! Confirmación de duplicados exactos (ADR-0004).
//!
//! El hash solo agrupa candidatos con el mismo tamaño; la decisión la toma la comparación
//! byte a byte contra el representante de cada clase. Si una comparación falla por error de
//! lectura, el archivo queda en una clase propia: ante la duda se importa, nunca se descarta.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use crate::model::{Analyzed, Hash32, LibraryIndex};
use crate::platform::FsOps;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DedupeResult {
    /// `content_id` → id del ítem de la biblioteca que tiene ese mismo contenido.
    pub library_items_by_content: HashMap<u32, i64>,
    /// Grupos con el mismo (tamaño, hash) que la comparación de bytes separó.
    pub split_groups: usize,
    /// Comparaciones byte a byte que no se pudieron hacer (ruta, error).
    pub errors: Vec<(PathBuf, String)>,
    /// Comparaciones byte a byte realizadas.
    pub comparisons: usize,
}

/// Orden de preferencia entre copias idénticas: ruta más corta y, a igualdad, la primera en
/// orden alfabético sin distinguir mayúsculas (y luego exacto, para ser total).
pub fn preferred_copy(a: &Path, b: &Path) -> Ordering {
    let sa = a.to_string_lossy();
    let sb = b.to_string_lossy();
    sa.chars()
        .count()
        .cmp(&sb.chars().count())
        .then_with(|| sa.to_lowercase().cmp(&sb.to_lowercase()))
        .then_with(|| sa.cmp(&sb))
}

enum Member {
    Library(usize),
    Source(usize),
}

/// Asigna `content_id` a cada analizado: dos archivos comparten id solo si son idénticos
/// byte a byte. Incluye en la comparación los archivos de la biblioteca (`library_root` +
/// `rel_path`). Los ids son deterministas: dependen del contenido y las rutas, no del orden
/// de `analyzed`.
pub fn confirm(
    analyzed: &mut [Analyzed],
    library: &LibraryIndex,
    library_root: &Path,
    fs: &dyn FsOps,
) -> io::Result<DedupeResult> {
    confirm_par(analyzed, library, library_root, fs, 1, &|_| {}, &|| false).map(|r| r.expect("sin cancelación"))
}

/// Avance de la comparación: grupos y bytes de los grupos ya resueltos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConfirmProgress {
    pub groups_done: u64,
    pub groups_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// Grupo de candidatos con el mismo (tamaño, hash) y al menos un origen, con sus miembros en
/// orden fijo.
struct Group {
    size: u64,
    members: Vec<Member>,
    paths: Vec<PathBuf>,
}

/// Clase local de cada miembro, errores y comparaciones hechas en un grupo.
type Solved = (Vec<usize>, Vec<(PathBuf, String)>, usize);

/// Resuelve las clases de un grupo comparando cada miembro con el representante de cada clase.
fn solve(group: &Group, fs: &dyn FsOps) -> Solved {
    let mut reps: Vec<usize> = Vec::new();
    let mut class_of = Vec::with_capacity(group.paths.len());
    let mut errors = Vec::new();
    let mut comparisons = 0usize;
    for (k, path) in group.paths.iter().enumerate() {
        let mut joined = None;
        for (c, &rep) in reps.iter().enumerate() {
            comparisons += 1;
            match fs.files_equal(&group.paths[rep], path) {
                Ok(true) => {
                    joined = Some(c);
                    break;
                }
                Ok(false) => {}
                Err(e) => errors.push((path.clone(), e.to_string())),
            }
        }
        let c = match joined {
            Some(c) => c,
            None => {
                reps.push(k);
                reps.len() - 1
            }
        };
        class_of.push(c);
    }
    (class_of, errors, comparisons)
}

/// Como [`confirm`], pero compara los grupos en paralelo (`threads` = 0: automático), informa
/// avance y se puede cancelar (`Ok(None)`). Los grupos son independientes: cada hilo resuelve
/// las clases de un grupo y los ids se asignan después en el orden fijo de los grupos, así que
/// el resultado es el mismo con cualquier número de hilos.
pub fn confirm_par(
    analyzed: &mut [Analyzed],
    library: &LibraryIndex,
    library_root: &Path,
    fs: &dyn FsOps,
    threads: usize,
    progress: &(dyn Fn(ConfirmProgress) + Sync),
    cancelled: &(dyn Fn() -> bool + Sync),
) -> io::Result<Option<DedupeResult>> {
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
    use std::sync::Mutex;

    let mut result = DedupeResult::default();
    let mut groups: BTreeMap<(u64, Hash32), Vec<Member>> = BTreeMap::new();
    for (i, f) in library.files.iter().enumerate() {
        groups.entry((f.size, f.hash)).or_default().push(Member::Library(i));
    }
    for (i, a) in analyzed.iter().enumerate() {
        groups.entry((a.file.size, a.hash)).or_default().push(Member::Source(i));
    }

    let lib_path = |i: usize| -> PathBuf {
        let rel = &library.files[i].rel_path;
        let mut p = library_root.to_path_buf();
        for part in rel.split('/') {
            p.push(part);
        }
        p
    };

    // Biblioteca primero (por ruta relativa), luego orígenes por ruta preferida.
    let mut work: Vec<Group> = Vec::new();
    for ((size, _), mut members) in groups {
        members.sort_by(|x, y| match (x, y) {
            (Member::Library(a), Member::Library(b)) => library.files[*a].rel_path.cmp(&library.files[*b].rel_path),
            (Member::Library(_), Member::Source(_)) => Ordering::Less,
            (Member::Source(_), Member::Library(_)) => Ordering::Greater,
            (Member::Source(a), Member::Source(b)) => preferred_copy(&analyzed[*a].file.path, &analyzed[*b].file.path),
        });
        if !members.iter().any(|m| matches!(m, Member::Source(_))) {
            continue;
        }
        let paths = members
            .iter()
            .map(|m| match m {
                Member::Library(i) => lib_path(*i),
                Member::Source(i) => analyzed[*i].file.path.clone(),
            })
            .collect();
        work.push(Group { size, members, paths });
    }

    // Solo los grupos de 2 o más necesitan leer; el resto es una clase propia sin comparar.
    let multi: Vec<usize> = (0..work.len()).filter(|&g| work[g].members.len() > 1).collect();
    let weight = |g: &Group| g.size.saturating_mul(g.members.len() as u64);
    let total = ConfirmProgress {
        groups_done: 0,
        groups_total: multi.len() as u64,
        bytes_done: 0,
        bytes_total: multi.iter().map(|&g| weight(&work[g])).sum(),
    };
    progress(total);

    let solved: Vec<Mutex<Option<Solved>>> = (0..work.len()).map(|_| Mutex::new(None)).collect();
    let threads = if threads == 0 {
        std::thread::available_parallelism().map(|x| x.get()).unwrap_or(4).min(8)
    } else {
        threads
    }
    .clamp(1, 64);
    let next = AtomicUsize::new(0);
    let groups_done = AtomicU64::new(0);
    let bytes_done = AtomicU64::new(0);
    let stop = AtomicBool::new(false);
    let report = Mutex::new(());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                if stop.load(Relaxed) || cancelled() {
                    stop.store(true, Relaxed);
                    break;
                }
                let n = next.fetch_add(1, Relaxed);
                let Some(&g) = multi.get(n) else { break };
                let group = &work[g];
                *solved[g].lock().unwrap() = Some(solve(group, fs));
                // Serializado para que el avance nunca retroceda.
                let _guard = report.lock().unwrap();
                let gd = groups_done.fetch_add(1, Relaxed) + 1;
                let bd = bytes_done.fetch_add(weight(group), Relaxed) + weight(group);
                progress(ConfirmProgress { groups_done: gd, bytes_done: bd, ..total });
            });
        }
    });
    if stop.load(Relaxed) {
        return Ok(None);
    }

    let mut next_id: u32 = 1;
    for (g, group) in work.iter().enumerate() {
        let (class_of, errors, comparisons) = solved[g].lock().unwrap().take().unwrap_or((vec![0], Vec::new(), 0));
        result.errors.extend(errors);
        result.comparisons += comparisons;
        let n_classes = class_of.iter().max().map_or(1, |m| m + 1);
        // Id de cada clase local, asignado en orden de aparición, con el ítem de biblioteca de
        // su representante.
        let mut ids: Vec<Option<(u32, Option<i64>)>> = vec![None; n_classes];
        let mut assigned_ids: Vec<u32> = Vec::new();
        for (m, &c) in group.members.iter().zip(&class_of) {
            let id = match ids[c] {
                Some((id, _)) => id,
                None => {
                    let id = next_id;
                    next_id += 1;
                    let item = match m {
                        Member::Library(i) => Some(library.files[*i].item_id),
                        Member::Source(_) => None,
                    };
                    ids[c] = Some((id, item));
                    id
                }
            };
            if let Member::Source(i) = m {
                analyzed[*i].content_id = id;
                assigned_ids.push(id);
            }
        }
        if n_classes > 1 {
            result.split_groups += 1;
        }
        // Solo interesan las clases de la biblioteca a las que se unió algún origen.
        for (id, item) in ids.into_iter().flatten() {
            if let Some(item) = item {
                if assigned_ids.contains(&id) {
                    result.library_items_by_content.insert(id, item);
                }
            }
        }
    }
    Ok(Some(result))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::{FileClass, LibraryFile, MediaKind, SourceFile};
    use std::sync::Mutex;

    /// Doble de `FsOps` que compara por un mapa de contenido "real" y registra llamadas.
    pub struct FakeFs {
        /// Contenido verdadero de cada ruta (lo que vería la comparación de bytes).
        pub content: HashMap<PathBuf, Vec<u8>>,
        pub fail: Vec<PathBuf>,
        pub calls: Mutex<Vec<(PathBuf, PathBuf)>>,
    }

    impl FakeFs {
        pub fn new() -> Self {
            Self { content: HashMap::new(), fail: Vec::new(), calls: Mutex::new(Vec::new()) }
        }
    }

    impl FsOps for FakeFs {
        fn copy_no_replace(&self, _: &Path, _: &Path) -> io::Result<()> {
            unimplemented!()
        }
        fn rename_no_replace(&self, _: &Path, _: &Path) -> io::Result<()> {
            unimplemented!()
        }
        fn remove_file(&self, _: &Path) -> io::Result<()> {
            unimplemented!()
        }
        fn create_dir_all(&self, _: &Path) -> io::Result<()> {
            unimplemented!()
        }
        fn same_volume(&self, _: &Path, _: &Path) -> io::Result<bool> {
            unimplemented!()
        }
        fn free_space(&self, _: &Path) -> io::Result<u64> {
            unimplemented!()
        }
        fn exists(&self, p: &Path) -> bool {
            self.content.contains_key(p)
        }
        fn hash_file(&self, p: &Path) -> io::Result<Hash32> {
            self.content
                .get(p)
                .map(|c| crate::hash::hash_bytes(c))
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no existe"))
        }
        fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool> {
            self.calls.lock().unwrap().push((a.to_path_buf(), b.to_path_buf()));
            if self.fail.iter().any(|f| f == a || f == b) {
                return Err(io::Error::other("fallo de lectura"));
            }
            Ok(self.content.get(a) == self.content.get(b))
        }
    }

    fn src(path: &str, size: u64, hash: u8) -> Analyzed {
        Analyzed {
            file: SourceFile {
                path: PathBuf::from(path),
                size,
                mtime: None,
                ext: "jpg".into(),
                class: FileClass::Media(MediaKind::Image),
            },
            hash: Hash32([hash; 32]),
            meta: None,
            meta_error: None,
            sidecar_time: None,
            dhash: None,
            thumb_dims: None,
            content_id: 0,
        }
    }

    #[test]
    fn identical_copies_share_id_and_distinct_files_do_not() {
        let mut fs = FakeFs::new();
        for p in ["C:/a/1.jpg", "C:/b/copia.jpg", "C:/c/x/otra.jpg"] {
            fs.content.insert(PathBuf::from(p), b"AAA".to_vec());
        }
        fs.content.insert(PathBuf::from("C:/d/2.jpg"), b"BBB".to_vec());
        let mut v = vec![src("C:/b/copia.jpg", 3, 1), src("C:/a/1.jpg", 3, 1), src("C:/d/2.jpg", 3, 2), src("C:/c/x/otra.jpg", 3, 1)];
        let r = confirm(&mut v, &LibraryIndex::default(), Path::new("L:/"), &fs).unwrap();
        assert_eq!(v[0].content_id, v[1].content_id);
        assert_eq!(v[0].content_id, v[3].content_id);
        assert_ne!(v[0].content_id, v[2].content_id);
        assert_ne!(v[2].content_id, 0);
        assert_eq!(r.split_groups, 0);
        // Cada copia se compara contra el representante (la ruta preferida).
        let calls = fs.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|(rep, _)| rep == Path::new("C:/a/1.jpg")));
    }

    #[test]
    fn same_hash_but_different_bytes_is_split() {
        let mut fs = FakeFs::new();
        fs.content.insert(PathBuf::from("C:/a.jpg"), b"AAA".to_vec());
        fs.content.insert(PathBuf::from("C:/b.jpg"), b"AAB".to_vec());
        fs.content.insert(PathBuf::from("C:/c.jpg"), b"AAB".to_vec());
        let mut v = vec![src("C:/a.jpg", 3, 7), src("C:/b.jpg", 3, 7), src("C:/c.jpg", 3, 7)];
        let r = confirm(&mut v, &LibraryIndex::default(), Path::new("L:/"), &fs).unwrap();
        assert_ne!(v[0].content_id, v[1].content_id);
        assert_eq!(v[1].content_id, v[2].content_id);
        assert_eq!(r.split_groups, 1);
    }

    #[test]
    fn read_error_keeps_the_file_apart() {
        let mut fs = FakeFs::new();
        fs.content.insert(PathBuf::from("C:/a.jpg"), b"AAA".to_vec());
        fs.content.insert(PathBuf::from("C:/b.jpg"), b"AAA".to_vec());
        fs.fail.push(PathBuf::from("C:/b.jpg"));
        let mut v = vec![src("C:/a.jpg", 3, 1), src("C:/b.jpg", 3, 1)];
        let r = confirm(&mut v, &LibraryIndex::default(), Path::new("L:/"), &fs).unwrap();
        assert_ne!(v[0].content_id, v[1].content_id);
        assert_eq!(r.errors.len(), 1);
    }

    #[test]
    fn different_sizes_never_compared() {
        let fs = FakeFs::new();
        let mut v = vec![src("C:/a.jpg", 3, 1), src("C:/b.jpg", 4, 1)];
        confirm(&mut v, &LibraryIndex::default(), Path::new("L:/"), &fs).unwrap();
        assert_ne!(v[0].content_id, v[1].content_id);
        assert!(fs.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn matches_files_already_in_library() {
        let mut fs = FakeFs::new();
        let root = PathBuf::from("L:/lib");
        fs.content.insert(root.join("2019").join("03").join("x.jpg"), b"AAA".to_vec());
        fs.content.insert(PathBuf::from("C:/a.jpg"), b"AAA".to_vec());
        fs.content.insert(PathBuf::from("C:/b.jpg"), b"AAA".to_vec());
        let lib = LibraryIndex {
            files: vec![LibraryFile::basic(42, "2019/03/x.jpg", 3, Hash32([1; 32]))],
            taken_stems: Default::default(),
        };
        let mut v = vec![src("C:/b.jpg", 3, 1), src("C:/a.jpg", 3, 1)];
        let r = confirm(&mut v, &lib, &root, &fs).unwrap();
        assert_eq!(v[0].content_id, v[1].content_id);
        assert_eq!(r.library_items_by_content.get(&v[0].content_id), Some(&42));
        // Biblioteca con mismo hash pero bytes distintos: no cuenta.
        let mut fs2 = FakeFs::new();
        fs2.content.insert(root.join("2019").join("03").join("x.jpg"), b"ZZZ".to_vec());
        fs2.content.insert(PathBuf::from("C:/a.jpg"), b"AAA".to_vec());
        let mut v = vec![src("C:/a.jpg", 3, 1)];
        let r = confirm(&mut v, &lib, &root, &fs2).unwrap();
        assert!(r.library_items_by_content.is_empty());
    }

    #[test]
    fn ids_do_not_depend_on_input_order() {
        let mut fs = FakeFs::new();
        for (p, c) in [("C:/a.jpg", "A"), ("C:/b.jpg", "B"), ("C:/c.jpg", "A")] {
            fs.content.insert(PathBuf::from(p), c.as_bytes().to_vec());
        }
        let mk = || vec![src("C:/a.jpg", 1, 1), src("C:/b.jpg", 1, 2), src("C:/c.jpg", 1, 1)];
        let mut v1 = mk();
        confirm(&mut v1, &LibraryIndex::default(), Path::new("L:/"), &fs).unwrap();
        let mut v2 = mk();
        v2.reverse();
        confirm(&mut v2, &LibraryIndex::default(), Path::new("L:/"), &fs).unwrap();
        let ids1: Vec<_> = v1.iter().map(|a| (a.file.path.clone(), a.content_id)).collect();
        let mut ids2: Vec<_> = v2.iter().map(|a| (a.file.path.clone(), a.content_id)).collect();
        ids2.reverse();
        assert_eq!(ids1, ids2);
    }

    #[test]
    fn preferred_copy_shortest_then_alphabetical() {
        assert_eq!(preferred_copy(Path::new("C:/a/b.jpg"), Path::new("C:/aa/b.jpg")), Ordering::Less);
        assert_eq!(preferred_copy(Path::new("C:/B.jpg"), Path::new("C:/a.jpg")), Ordering::Greater);
        assert_eq!(preferred_copy(Path::new("C:/a.jpg"), Path::new("C:/a.jpg")), Ordering::Equal);
    }

    /// Muchos grupos: copias exactas, grupos que la comparación separa y únicos.
    fn many() -> (FakeFs, Vec<Analyzed>) {
        let mut fs = FakeFs::new();
        let mut v = Vec::new();
        for g in 0..60u32 {
            for k in 0..(g % 5 + 1) {
                let p = format!("C:/g{g}/copia{k}.jpg");
                // En los grupos múltiplos de 7 la última copia difiere aunque el hash coincida.
                let body = if g % 7 == 0 && k > 0 && k == g % 5 { b"distinto".to_vec() } else { format!("c{g}").into_bytes() };
                fs.content.insert(PathBuf::from(&p), body);
                v.push(src(&p, 10 + g as u64, (g % 250) as u8));
            }
        }
        (fs, v)
    }

    #[test]
    fn parallel_confirm_matches_single_thread() {
        let (fs, base) = many();
        let mut one = base.clone();
        let r1 = confirm_par(&mut one, &LibraryIndex::default(), Path::new("L:/"), &fs, 1, &|_| {}, &|| false).unwrap().unwrap();
        assert!(r1.split_groups > 0);
        for threads in [3, 8] {
            let mut v = base.clone();
            let r = confirm_par(&mut v, &LibraryIndex::default(), Path::new("L:/"), &fs, threads, &|_| {}, &|| false).unwrap().unwrap();
            let ids = |x: &[Analyzed]| x.iter().map(|a| a.content_id).collect::<Vec<_>>();
            assert_eq!(ids(&v), ids(&one), "{threads} hilos");
            assert_eq!((r.split_groups, r.comparisons), (r1.split_groups, r1.comparisons));
        }
    }

    #[test]
    fn confirm_reports_progress_up_to_the_totals() {
        let (fs, mut v) = many();
        let last = Mutex::new(ConfirmProgress::default());
        let monotonic = std::sync::atomic::AtomicBool::new(true);
        confirm_par(&mut v, &LibraryIndex::default(), Path::new("L:/"), &fs, 4, &|p| {
            let mut l = last.lock().unwrap();
            if p.groups_done < l.groups_done || p.bytes_done < l.bytes_done {
                monotonic.store(false, std::sync::atomic::Ordering::SeqCst);
            }
            *l = p;
        }, &|| false)
        .unwrap()
        .unwrap();
        let l = *last.lock().unwrap();
        assert!(monotonic.load(std::sync::atomic::Ordering::SeqCst));
        assert!(l.groups_total > 0);
        assert_eq!((l.groups_done, l.bytes_done), (l.groups_total, l.bytes_total));
    }

    #[test]
    fn confirm_stops_when_cancelled() {
        let (fs, mut v) = many();
        assert!(confirm_par(&mut v, &LibraryIndex::default(), Path::new("L:/"), &fs, 4, &|_| {}, &|| true).unwrap().is_none());
    }
}
