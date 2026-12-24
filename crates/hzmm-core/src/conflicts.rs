//! Port of ipc/conflicts.ts: the resources more than one enabled pak ships.
//!
//! Base-game packs (`is_base_game_pak`, shared with the mod scan) and switched
//! off `.pak.disabled` files are left out. The extension and resource paths
//! compare case-insensitively, as UE mounts them on Windows. Folders given
//! with their place under Content/Paks (`located`) also get each conflict's
//! mount-order verdict: the folder of every pak, the pak the game actually
//! loads the resource from, and which others a rename can make win.
//!
//! The real scan keeps every pak's resource list by path + mtime + size (one
//! entry per path; past [`MAX_PAK_CACHE`] only those of the paks still there),
//! and its last full answer under the list of paks it read: a rescan with
//! nothing changed on disk hands back a copy. A scan that had to skip an
//! unreadable pak is not kept, so the next one tries that pak again. Its
//! warning is logged when the pak fails, then again only when its stamp or
//! error changed, or when it fails again after a scan that read it; one
//! whose size and time can't even be read (a link to a missing file) is
//! warned about on every scan, as 1.x did. A pak that changed while it was
//! read (a switch or install runs beside the scan) counts as unreadable, so
//! its list is never kept under a stamp it wasn't read at.

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::fsx;
use crate::logger::Logger;
use crate::mods_order::{pak_load_key, pick_winning_name_at};
use crate::node_path as np;
use crate::pak::{is_base_game_pak, try_read_pak_index};
use crate::steam::{js_cmp, list_paks_dirs, PaksDir};
use crate::types::PakConflict;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

/// Resource lists the scan keeps, unless more paks than that are there.
pub const MAX_PAK_CACHE: usize = 256;

/// What tells a pak's contents apart on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub mtime: Option<SystemTime>,
    pub size: u64,
}

/// A pak's resource list (up to a million paths) kept by path + stamp. At
/// most one entry per path: a pak rebuilt in place drops its old list.
#[derive(Default)]
pub struct PakIndexCache {
    entries: HashMap<String, (Stamp, Arc<Vec<String>>)>,
}

impl PakIndexCache {
    pub fn get(&mut self, file_path: &str, stamp: Stamp, read: impl FnOnce(&str) -> Result<Vec<String>>) -> Result<Arc<Vec<String>>> {
        if let Some((kept, hit)) = self.entries.get(file_path) {
            if *kept == stamp {
                return Ok(hit.clone());
            }
        }
        let resources = Arc::new(read(file_path)?);
        self.entries.insert(file_path.to_string(), (stamp, resources.clone()));
        Ok(resources)
    }

    /// Past the cap the lists of paks no longer there go (removed, or switched
    /// off: up to the cap those wait to be switched on again). Never those of
    /// `there`: a scan asks for all of them, in the same order each time, so
    /// with a pak too many every one would be gone when its turn came.
    fn trim(&mut self, there: &[Pak]) {
        if self.entries.len() > MAX_PAK_CACHE {
            let there: HashSet<&str> = there.iter().map(|p| p.file_path.as_str()).collect();
            self.entries.retain(|path, _| there.contains(path.as_str()));
        }
    }
}

#[derive(PartialEq)]
struct Signature {
    located: bool,
    /// (folder, path, stamp) of every pak read, in scan order.
    paks: Vec<(String, String, Stamp)>,
}

struct KeptScan {
    signature: Signature,
    conflicts: Vec<PakConflict>,
}

#[derive(Default)]
struct Inner {
    cache: PakIndexCache,
    last_scan: Option<KeptScan>,
    /// The paks the last real scan could not read, by path: the stamp and
    /// error it warned about. The next scan reads them again but warns only
    /// for a pak whose stamp or error is new, so one that stays locked is
    /// logged once, not on every refresh. (One without a stamp, whose size
    /// and time could not be read, is not listed: it is warned about on
    /// every scan.)
    unreadable: HashMap<String, (Stamp, String)>,
}

/// The real scan's memory. Its lock also runs one real scan at a time.
#[derive(Default)]
pub struct State {
    inner: Mutex<Inner>,
    /// Full computations run (tests tell a kept answer from a new one).
    #[cfg(test)]
    computed: std::sync::atomic::AtomicUsize,
}

impl State {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Forget the kept answer.
    pub fn reset(&self) {
        self.lock().last_scan = None;
    }
}

/// Plain folders, with no place under Content/Paks.
pub fn plain_dirs(dirs: &[String]) -> Vec<PaksDir> {
    dirs.iter().map(|d| PaksDir { dir: d.clone(), rel: String::new() }).collect()
}

/// `/\.pak$/i`.
fn has_pak_ext(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() >= 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".pak")
}

struct Pak {
    file_path: String,
    file: String,
    rel: String,
    stamp: Stamp,
}

/// What a pak's metadata says about its contents.
fn stamp_of(md: &std::fs::Metadata) -> Stamp {
    Stamp { mtime: md.modified().ok(), size: md.len() }
}

/// `read` for the kept lists: an error when the pak is no longer the one
/// stamped before the read. Switches, installs and removals run beside the
/// scan; a list read across one (the file renamed away or rewritten
/// mid-read) must not be kept under the old stamp, which a switch back
/// would bring back unchanged.
fn read_unchanged(file_path: &str, stamp: Stamp, read: &dyn Fn(&str) -> Result<Vec<String>>) -> Result<Vec<String>> {
    let resources = read(file_path)?;
    match fsx::stat(file_path) {
        Ok(md) if md.is_file() && stamp_of(&md) == stamp => Ok(resources),
        Ok(_) => Err(Error::msg("it changed while it was read")),
        Err(err) => Err(err.into()),
    }
}

/// The conflicts among the paks in `paks_dirs`, read with `read`. With
/// `kept` (the real scan) lists come through its cache and an unchanged
/// folder set gets the last answer back. `located`: give each conflict its
/// mount-order verdict.
pub fn find_conflicts_with(
    log: &Logger,
    paks_dirs: &[PaksDir],
    located: bool,
    read: &dyn Fn(&str) -> Result<Vec<String>>,
    kept: Option<&State>,
) -> Result<Vec<PakConflict>> {
    let mut inner = kept.map(State::lock);

    // The paks to read, in scan order: folder by folder, as the folder lists them.
    let mut paks: Vec<Pak> = Vec::new();
    let mut skipped = false;
    for entry in paks_dirs {
        if !fsx::exists(&entry.dir) {
            continue;
        }
        for file in fsx::read_dir_names(&entry.dir)? {
            if !has_pak_ext(&file) || is_base_game_pak(&file, &entry.dir) {
                continue;
            }
            let file_path = np::join2(&entry.dir, &file);
            // A pak can vanish between the listing and the stat (an install,
            // remove or toggle running): skip it, not the whole scan.
            match fsx::stat(&file_path) {
                Ok(md) if md.is_file() => {
                    paks.push(Pak { file_path, file, rel: entry.rel.clone(), stamp: stamp_of(&md) });
                }
                Ok(_) => {}
                Err(err) => {
                    skipped = true;
                    log.warn(format!("Conflict scan: skipping unreadable pak \"{file}\": {}", Error::from(err).message));
                }
            }
        }
    }

    let signature = inner.as_ref().map(|_| Signature {
        located,
        paks: paks.iter().map(|p| (p.rel.clone(), p.file_path.clone(), p.stamp)).collect(),
    });
    if let (Some(inner), Some(sig)) = (inner.as_ref(), signature.as_ref()) {
        if let Some(last) = inner.last_scan.as_ref().filter(|l| !skipped && l.signature == *sig) {
            return Ok(last.conflicts.clone());
        }
    }
    #[cfg(test)]
    if let Some(s) = kept {
        s.computed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    // Every resource counts once per pak that ships it, however often that
    // pak lists it. Its first owner (and spelling, the one shown) is noted
    // with the order it was first met in; later owners join a list that stays
    // empty for a resource only one pak has.
    struct Met {
        order: usize,
        /// (owner, index in its list): the first owner and spelling.
        first: (usize, usize),
        more: Vec<usize>,
    }
    let mut owners: Vec<(&str, &str, Arc<Vec<String>>)> = Vec::new();
    let mut met: HashMap<String, Met> = HashMap::new();
    let mut unreadable = HashMap::new();
    for pak in &paks {
        let resources = match inner.as_mut() {
            Some(inner) => inner.cache.get(&pak.file_path, pak.stamp, |p| read_unchanged(p, pak.stamp, read)),
            None => read(&pak.file_path).map(Arc::new),
        };
        let resources = match resources {
            Ok(r) => r,
            Err(err) => {
                skipped = true;
                let failure = (pak.stamp, err.message);
                if inner.as_ref().and_then(|i| i.unreadable.get(&pak.file_path)) != Some(&failure) {
                    log.warn(format!("Conflict scan: skipping unreadable pak \"{}\": {}", pak.file, failure.1));
                }
                unreadable.insert(pak.file_path.clone(), failure);
                continue;
            }
        };
        let owner = owners.len();
        for (i, resource) in resources.iter().enumerate() {
            let order = met.len();
            met.entry(resource.to_lowercase())
                .and_modify(|m| {
                    if *m.more.last().unwrap_or(&m.first.0) != owner {
                        m.more.push(owner);
                    }
                })
                .or_insert(Met { order, first: (owner, i), more: Vec::new() });
        }
        owners.push((&pak.file, &pak.rel, resources));
    }

    // Conflicts come out in the order their resource was first met.
    let mut shared: Vec<&Met> = met.values().filter(|m| !m.more.is_empty()).collect();
    shared.sort_by_key(|m| m.order);
    let mut conflicts = Vec::with_capacity(shared.len());
    for m in shared {
        let resource = owners[m.first.0].2[m.first.1].clone();
        let own: Vec<usize> = std::iter::once(m.first.0).chain(m.more.iter().copied()).collect();
        let mods: Vec<String> = own.iter().map(|&o| owners[o].0.to_string()).collect();
        if !located {
            conflicts.push(PakConflict { resource, mods, ..Default::default() });
            continue;
        }
        let keys: Vec<String> = own.iter().map(|&o| pak_load_key(owners[o].1, owners[o].0)).collect();
        let mut top = 0;
        for (i, k) in keys.iter().enumerate() {
            if js_cmp(k, &keys[top]) == Ordering::Greater {
                top = i;
            }
        }
        let can_win = own
            .iter()
            .enumerate()
            .filter(|&(i, &o)| {
                let rivals: Vec<String> = keys.iter().enumerate().filter(|&(j, _)| j != i).map(|(_, k)| k.clone()).collect();
                i != top && pick_winning_name_at(owners[o].0, owners[o].1, &rivals).is_some()
            })
            .map(|(_, &o)| owners[o].0.to_string())
            .collect();
        conflicts.push(PakConflict {
            resource,
            dirs: Some(own.iter().map(|&o| owners[o].1.to_string()).collect()),
            winner: Some(mods[top].clone()),
            can_win: Some(can_win),
            mods,
        });
    }

    if let (Some(inner), Some(signature)) = (inner.as_mut(), signature) {
        inner.last_scan = (!skipped).then(|| KeptScan { signature, conflicts: conflicts.clone() });
        inner.unreadable = unreadable;
        inner.cache.trim(&paks);
    }
    Ok(conflicts)
}

/// The real scan: the pak parser, through the kept lists and answer. A pak
/// that can't be read (gone, locked) is skipped and read again next time;
/// one that holds nothing the parser understands is kept as [].
pub fn find_conflicts(core: &Core, paks_dirs: &[PaksDir], located: bool) -> Result<Vec<PakConflict>> {
    let log = &core.log;
    let read = |p: &str| try_read_pak_index(p, log).map_err(Error::from);
    find_conflicts_with(log, paks_dirs, located, &read, Some(&core.state.conflicts))
}

/// `conflicts:scan`.
pub fn scan(core: &Core) -> Result<Vec<PakConflict>> {
    let Some(game_path) = core.game_path() else {
        return Ok(Vec::new());
    };
    let paks_dirs = list_paks_dirs(&game_path);
    let conflicts = find_conflicts(core, &paks_dirs, true)?;
    core.log.info(format!(
        "Conflict scan complete: {} conflicts found across {} directories",
        conflicts.len(),
        paks_dirs.len()
    ));
    Ok(conflicts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::{test_core, TestCore};
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, UNIX_EPOCH};

    fn make_pak(dir: &str, name: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(np::join2(dir, name), "fake-pak-bytes").unwrap();
    }

    /// A reader that maps a pak's file name to its resources.
    fn stub(map: &[(&str, &[&str])]) -> impl Fn(&str) -> Result<Vec<String>> {
        let map: HashMap<String, Vec<String>> =
            map.iter().map(|(k, v)| (k.to_string(), v.iter().map(|s| s.to_string()).collect())).collect();
        move |p| Ok(map.get(&np::basename(p)).cloned().unwrap_or_default())
    }

    fn plain(t: &TestCore, dirs: &[&str], read: &dyn Fn(&str) -> Result<Vec<String>>) -> Vec<PakConflict> {
        let dirs: Vec<String> = dirs.iter().map(|d| d.to_string()).collect();
        find_conflicts_with(&t.log, &plain_dirs(&dirs), false, read, None).unwrap()
    }

    fn c(resource: &str, mods: &[&str]) -> PakConflict {
        PakConflict { resource: resource.into(), mods: mods.iter().map(|m| m.to_string()).collect(), ..Default::default() }
    }

    fn located(resource: &str, mods: &[&str], dirs: &[&str], winner: &str, can_win: &[&str]) -> PakConflict {
        let v = |s: &[&str]| s.iter().map(|m| m.to_string()).collect::<Vec<_>>();
        PakConflict { resource: resource.into(), mods: v(mods), dirs: Some(v(dirs)), winner: Some(winner.into()), can_win: Some(v(can_win)) }
    }

    fn pd(dir: &str, rel: &str) -> PaksDir {
        PaksDir { dir: dir.into(), rel: rel.into() }
    }

    // --- conflicts.test.js ---------------------------------------------------------

    #[test]
    fn nothing_shared_nothing_reported() {
        let t = test_core();
        let d = t.root_str();
        assert!(plain(&t, &[&d], &stub(&[])).is_empty());
        make_pak(&d, "A.pak");
        make_pak(&d, "B.pak");
        let read = stub(&[("A.pak", &["Game/Content/A.uasset"]), ("B.pak", &["Game/Content/B.uasset"])]);
        assert!(plain(&t, &[&d], &read).is_empty());
    }

    #[test]
    fn flags_a_resource_shared_by_two_paks() {
        let t = test_core();
        let d = t.root_str();
        make_pak(&d, "A.pak");
        make_pak(&d, "B.pak");
        let read = stub(&[("A.pak", &["Game/Content/Shared.uasset"]), ("B.pak", &["Game/Content/Shared.uasset"])]);
        assert_eq!(plain(&t, &[&d], &read), vec![c("Game/Content/Shared.uasset", &["A.pak", "B.pak"])]);
    }

    #[test]
    fn conflicts_come_out_in_the_order_their_resource_was_first_met() {
        let t = test_core();
        let d = t.root_str();
        for p in ["A.pak", "B.pak", "C.pak"] {
            make_pak(&d, p);
        }
        let read = stub(&[("A.pak", &["x.uasset", "y.uasset"]), ("B.pak", &["x.uasset", "z.uasset"]), ("C.pak", &["y.uasset"])]);
        assert_eq!(plain(&t, &[&d], &read), vec![c("x.uasset", &["A.pak", "B.pak"]), c("y.uasset", &["A.pak", "C.pak"])]);
        let read = stub(&[("A.pak", &["x.uasset", "y.uasset"]), ("B.pak", &["y.uasset"]), ("C.pak", &["x.uasset"])]);
        assert_eq!(plain(&t, &[&d], &read), vec![c("x.uasset", &["A.pak", "C.pak"]), c("y.uasset", &["A.pak", "B.pak"])]);
    }

    #[test]
    fn a_pak_is_in_no_conflict_with_itself() {
        let t = test_core();
        let d = t.root_str();
        make_pak(&d, "A.pak");
        let twice: &[&str] = &["x.uasset", "X.uasset"];
        assert!(plain(&t, &[&d], &stub(&[("A.pak", twice)])).is_empty());
        make_pak(&d, "B.pak");
        assert_eq!(
            plain(&t, &[&d], &stub(&[("A.pak", twice), ("B.pak", twice)])),
            vec![c("x.uasset", &["A.pak", "B.pak"])]
        );
    }

    #[test]
    fn skips_engine_packs_and_switched_off_paks() {
        let t = test_core();
        let d = t.root_str();
        make_pak(&d, "pakchunk0-WindowsNoEditor.pak");
        make_pak(&d, "MyMod.pak");
        let read = stub(&[("pakchunk0-WindowsNoEditor.pak", &["Shared.uasset"]), ("MyMod.pak", &["Shared.uasset"])]);
        assert!(plain(&t, &[&d], &read).is_empty());

        let t = test_core();
        let d = t.root_str();
        make_pak(&d, "global.pak");
        make_pak(&d, "Mod.pak");
        assert!(plain(&t, &[&d], &stub(&[("global.pak", &["x.uasset"]), ("Mod.pak", &["x.uasset"])])).is_empty());

        let t = test_core();
        let d = t.root_str();
        make_pak(&d, "A.pak.disabled");
        make_pak(&d, "B.pak");
        assert!(plain(&t, &[&d], &stub(&[("A.pak.disabled", &["Shared.uasset"]), ("B.pak", &["Shared.uasset"])])).is_empty());
    }

    #[test]
    fn searches_several_folders_and_skips_one_that_is_not_there() {
        let t = test_core();
        let (d1, d2) = (np::join2(&t.root_str(), "one"), np::join2(&t.root_str(), "two"));
        make_pak(&d1, "A.pak");
        make_pak(&d2, "B.pak");
        let read = stub(&[("A.pak", &["x.uasset"]), ("B.pak", &["x.uasset"])]);
        assert_eq!(plain(&t, &[&d1, &d2], &read), vec![c("x.uasset", &["A.pak", "B.pak"])]);
        let ghost = np::join2(&t.root_str(), "no-such-dir");
        assert!(plain(&t, &[&ghost, &d1], &read).is_empty());
    }

    #[test]
    fn names_the_pak_the_game_loads_and_who_a_rename_can_still_make_win() {
        let t = test_core();
        let root = t.root_str();
        let (tilde, mods) = (np::join2(&root, "~mods"), np::join2(&root, "mods"));
        make_pak(&tilde, "Alpha_P.pak");
        make_pak(&tilde, "Beta_P.pak");
        make_pak(&mods, "Zeta_P.pak");
        let read = stub(&[("Alpha_P.pak", &["x.uasset"]), ("Beta_P.pak", &["x.uasset"]), ("Zeta_P.pak", &["x.uasset"])]);
        let dirs = [pd(&tilde, "~mods"), pd(&root, ""), pd(&mods, "mods")];
        // Zeta sorts last by name, but ~mods loads after Paks/mods/.
        assert_eq!(
            find_conflicts_with(&t.log, &dirs, true, &read, None).unwrap(),
            vec![located("x.uasset", &["Alpha_P.pak", "Beta_P.pak", "Zeta_P.pak"], &["~mods", "~mods", "mods"], "Beta_P.pak", &["Alpha_P.pak"])]
        );

        // A single-folder group matches the plain alphabetical verdict.
        let t = test_core();
        let tilde = np::join2(&t.root_str(), "~mods");
        make_pak(&tilde, "A.pak");
        make_pak(&tilde, "B.pak");
        let read = stub(&[("A.pak", &["x.uasset"]), ("B.pak", &["x.uasset"])]);
        assert_eq!(
            find_conflicts_with(&t.log, &[pd(&tilde, "~mods")], true, &read, None).unwrap(),
            vec![located("x.uasset", &["A.pak", "B.pak"], &["~mods", "~mods"], "B.pak", &["A.pak"])]
        );
    }

    // --- the index cache -------------------------------------------------

    fn st(ms: u64, size: u64) -> Stamp {
        Stamp { mtime: Some(UNIX_EPOCH + Duration::from_millis(ms)), size }
    }

    struct Counting(RefCell<Vec<String>>);
    impl Counting {
        fn read(&self) -> impl FnOnce(&str) -> Result<Vec<String>> + '_ {
            move |p| {
                self.0.borrow_mut().push(p.to_string());
                Ok(vec![format!("{p}/res.uasset")])
            }
        }
        fn calls(&self) -> Vec<String> {
            self.0.borrow().clone()
        }
    }

    #[test]
    fn the_cache_hands_back_the_same_list_for_the_same_stamp() {
        let r = Counting(RefCell::new(vec![]));
        let mut cache = PakIndexCache::default();
        let first = cache.get("A.pak", st(100, 10), r.read()).unwrap();
        let second = cache.get("A.pak", st(100, 10), r.read()).unwrap();
        assert_eq!(r.calls(), vec!["A.pak"]);
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn a_changed_pak_drops_its_own_stale_entry_only() {
        let r = Counting(RefCell::new(vec![]));
        let mut cache = PakIndexCache::default();
        cache.get("A.pak", st(100, 10), r.read()).unwrap();
        cache.get("A.pak", st(200, 20), r.read()).unwrap();
        cache.get("A.pak", st(100, 10), r.read()).unwrap();
        assert_eq!(r.calls().len(), 3);

        let r = Counting(RefCell::new(vec![]));
        let mut cache = PakIndexCache::default();
        cache.get("A.pak", st(100, 10), r.read()).unwrap();
        cache.get("B.pak", st(100, 10), r.read()).unwrap();
        cache.get("A.pak", st(200, 20), r.read()).unwrap();
        cache.get("B.pak", st(100, 10), r.read()).unwrap();
        assert_eq!(r.calls(), vec!["A.pak", "B.pak", "A.pak"]);
    }

    #[test]
    fn a_library_of_any_size_is_read_once() {
        let m = memo();
        let names: Vec<String> = (0..MAX_PAK_CACHE + 44).map(|i| format!("pak{i:03}_P.pak")).collect();
        for n in &names {
            m.pak(n, &[&format!("{n}/res.uasset")]);
        }
        let reads = RefCell::new(Vec::new());
        let read = |p: &str| -> Result<Vec<String>> {
            reads.borrow_mut().push(np::basename(p));
            Ok(serde_json::from_str(&fs::read_to_string(p)?)?)
        };
        let dirs = [pd(&m.tilde, "~mods")];
        let scan = || find_conflicts_with(&m.t.log, &dirs, true, &read, Some(&m.state)).unwrap();
        scan();
        assert_eq!(reads.borrow().len(), names.len());
        // One pak new, one gone: only the new one is read.
        fs::remove_file(np::join2(&m.tilde, &names[0])).unwrap();
        m.pak("new_P.pak", &["new.uasset"]);
        scan();
        assert_eq!(reads.borrow()[names.len()..], ["new_P.pak"]);
        // The list of the one that is gone went with it.
        assert_eq!(m.state.lock().cache.entries.len(), names.len());
    }

    #[test]
    fn a_pak_switched_off_and_on_again_is_not_read_again() {
        let m = memo();
        m.pak("A_P.pak", &["x.uasset"]);
        m.pak("B_P.pak", &["x.uasset"]);
        let reads = Cell::new(0);
        let read = |p: &str| -> Result<Vec<String>> {
            reads.set(reads.get() + 1);
            Ok(serde_json::from_str(&fs::read_to_string(p)?)?)
        };
        let dirs = [pd(&m.tilde, "~mods")];
        let scan = || find_conflicts_with(&m.t.log, &dirs, true, &read, Some(&m.state)).unwrap().len();
        let (on, off) = (np::join2(&m.tilde, "B_P.pak"), np::join2(&m.tilde, "B_P.pak.disabled"));
        assert_eq!(scan(), 1);
        fs::rename(&on, &off).unwrap();
        assert_eq!(scan(), 0);
        fs::rename(&off, &on).unwrap();
        assert_eq!((scan(), reads.get()), (1, 2));
    }

    // --- conflicts-memo.test.js: the real scan keeps its last answer ---------------

    struct Memo {
        t: TestCore,
        tilde: String,
        state: State,
        fail: RefCell<HashSet<String>>,
    }

    fn memo() -> Memo {
        let t = test_core();
        let tilde = np::join2(&t.root_str(), "~mods");
        fs::create_dir_all(&tilde).unwrap();
        Memo { t, tilde, state: State::default(), fail: RefCell::new(HashSet::new()) }
    }

    impl Memo {
        /// A stand-in pak: its "index" is a JSON list of resource paths.
        fn pak(&self, name: &str, resources: &[&str]) {
            fs::write(np::join2(&self.tilde, name), serde_json::to_string(resources).unwrap()).unwrap();
        }
        fn find(&self, dirs: &[PaksDir], located: bool) -> Vec<PakConflict> {
            let read = |p: &str| -> Result<Vec<String>> {
                if self.fail.borrow().contains(&np::basename(p)) {
                    return Err(Error::msg("EBUSY: resource busy or locked"));
                }
                Ok(serde_json::from_str(&fs::read_to_string(p)?)?)
            };
            find_conflicts_with(&self.t.log, dirs, located, &read, Some(&self.state)).unwrap()
        }
        fn scan(&self) -> Vec<PakConflict> {
            self.find(&[pd(&self.tilde, "~mods")], true)
        }
        fn computed(&self) -> usize {
            self.state.computed.load(Relaxed)
        }
    }

    fn ab() -> PakConflict {
        located("x.uasset", &["A_P.pak", "B_P.pak"], &["~mods", "~mods"], "B_P.pak", &["A_P.pak"])
    }

    #[test]
    fn a_rescan_with_nothing_changed_returns_the_kept_answer() {
        let m = memo();
        m.pak("A_P.pak", &["x.uasset", "y.uasset"]);
        m.pak("B_P.pak", &["x.uasset"]);
        assert_eq!(m.scan(), vec![ab()]);
        assert_eq!(m.computed(), 1);
        assert_eq!(m.scan(), vec![ab()]);
        assert_eq!(m.computed(), 1);
        // Changing an answer handed out does not change the kept one.
        let mut first = m.scan();
        first[0].mods.push("Ghost.pak".into());
        assert_eq!(m.scan(), vec![ab()]);
    }

    #[test]
    fn a_pak_added_changed_or_switched_off_gives_a_fresh_answer() {
        let m = memo();
        m.pak("A_P.pak", &["x.uasset"]);
        m.pak("B_P.pak", &["y.uasset"]);
        assert!(m.scan().is_empty());
        m.pak("C_P.pak", &["y.uasset"]);
        assert_eq!(m.scan().iter().map(|c| c.resource.as_str()).collect::<Vec<_>>(), vec!["y.uasset"]);
        m.pak("A_P.pak", &["x.uasset", "y.uasset", "extra.uasset"]); // rebuilt: new size
        assert_eq!(m.scan()[0].mods, vec!["A_P.pak", "B_P.pak", "C_P.pak"]);
        fs::rename(np::join2(&m.tilde, "C_P.pak"), np::join2(&m.tilde, "C_P.pak.disabled")).unwrap();
        assert_eq!(m.scan()[0].mods, vec!["A_P.pak", "B_P.pak"]);
    }

    #[test]
    fn a_pak_that_could_not_be_read_is_tried_again() {
        let m = memo();
        m.pak("A_P.pak", &["x.uasset"]);
        m.pak("B_P.pak", &["x.uasset"]);
        m.fail.borrow_mut().insert("B_P.pak".into());
        assert!(m.scan().is_empty());
        assert!(crate::test_util::log_text(&m.t).contains("Conflict scan: skipping unreadable pak \"B_P.pak\": EBUSY"));
        m.fail.borrow_mut().clear(); // the lock is gone; nothing changed on disk
        assert_eq!(m.scan().iter().map(|c| c.mods.clone()).collect::<Vec<_>>(), vec![vec!["A_P.pak", "B_P.pak"]]);
    }

    #[test]
    fn a_pak_that_stays_unreadable_is_tried_every_time_and_logged_once() {
        let m = memo();
        m.pak("A_P.pak", &["x.uasset"]);
        m.pak("B_P.pak", &["x.uasset"]);
        let error = RefCell::new("EBUSY: resource busy or locked");
        let read = |p: &str| -> Result<Vec<String>> {
            if np::basename(p) == "B_P.pak" {
                return Err(Error::msg(*error.borrow()));
            }
            Ok(serde_json::from_str(&fs::read_to_string(p)?)?)
        };
        let dirs = [pd(&m.tilde, "~mods")];
        let scan = || find_conflicts_with(&m.t.log, &dirs, true, &read, Some(&m.state)).unwrap();
        let logged = || crate::test_util::log_text(&m.t).matches("skipping unreadable pak \"B_P.pak\"").count();
        for _ in 0..3 {
            assert!(scan().is_empty());
        }
        assert_eq!((m.computed(), logged()), (3, 1));
        // Another error, or the pak rebuilt, is logged again (once).
        *error.borrow_mut() = "EACCES: permission denied";
        assert!(scan().is_empty());
        assert_eq!(logged(), 2);
        m.pak("B_P.pak", &["x.uasset", "y.uasset"]);
        assert!(scan().is_empty());
        assert!(scan().is_empty());
        assert_eq!((m.computed(), logged()), (6, 3));
        // A scan without the real scan's memory logs every time.
        let plain_scan = || find_conflicts_with(&m.t.log, &dirs, true, &read, None).unwrap();
        plain_scan();
        plain_scan();
        assert_eq!(logged(), 5);
    }

    #[test]
    fn a_pak_switched_off_while_it_is_read_is_read_again_once_back() {
        let m = memo();
        m.pak("A_P.pak", &["x.uasset"]);
        m.pak("B_P.pak", &["x.uasset"]);
        let (on, off) = (np::join2(&m.tilde, "B_P.pak"), np::join2(&m.tilde, "B_P.pak.disabled"));
        // A switch lands between the scan's stat and its read of B: the read
        // finds nothing (as the parser does for a file it can't open).
        let switched = std::cell::Cell::new(false);
        let read = |p: &str| -> Result<Vec<String>> {
            if np::basename(p) == "B_P.pak" && !switched.replace(true) {
                fs::rename(&on, &off).unwrap();
            }
            match fs::read_to_string(p) {
                Ok(text) => Ok(serde_json::from_str(&text)?),
                Err(_) => Ok(Vec::new()),
            }
        };
        let dirs = [pd(&m.tilde, "~mods")];
        assert!(find_conflicts_with(&m.t.log, &dirs, true, &read, Some(&m.state)).unwrap().is_empty());
        let log = crate::test_util::log_text(&m.t);
        let gone = format!("Conflict scan: skipping unreadable pak \"B_P.pak\": ENOENT: no such file or directory, stat '{on}'");
        assert!(log.contains(&gone), "{log}");
        // Switched back on: same path, same mtime and size. Its list is read anew.
        fs::rename(&off, &on).unwrap();
        assert_eq!(m.scan(), vec![ab()]);
    }

    #[cfg(windows)]
    #[test]
    fn a_pak_that_leads_nowhere_is_skipped_with_node_s_stat_error() {
        let m = memo();
        m.pak("A_P.pak", &["x.uasset"]);
        // Listed, but nothing there to stat: a junction to a folder that is gone.
        let link = np::join2(&m.tilde, "B_P.pak");
        crate::test_util::make_junction(&link, &np::join2(&m.t.root_str(), "gone"));
        assert!(m.scan().is_empty());
        let log = crate::test_util::log_text(&m.t);
        let skipped = format!("Conflict scan: skipping unreadable pak \"B_P.pak\": ENOENT: no such file or directory, stat '{link}'");
        assert!(log.contains(&skipped), "{log}");
    }

    #[test]
    fn the_real_scan_reads_a_pak_again_that_was_locked() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = test_core();
        let dir = np::join2(&t.root_str(), "~mods");
        fs::create_dir_all(&dir).unwrap();
        let bytes = crate::pak::test_build::legacy_pak_file("../../../HumanitZ/", &["Content/x.uasset"]);
        fs::write(np::join2(&dir, "A_P.pak"), &bytes).unwrap();
        fs::write(np::join2(&dir, "B_P.pak"), &bytes).unwrap();
        let dirs = [pd(&dir, "~mods")];
        // Held open with no sharing (an antivirus scan, say): it can't be read.
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(np::join2(&dir, "B_P.pak")).unwrap();
        assert!(find_conflicts(&t, &dirs, true).unwrap().is_empty());
        assert!(crate::test_util::log_text(&t).contains("Conflict scan: skipping unreadable pak \"B_P.pak\""));
        drop(lock);
        let found = find_conflicts(&t, &dirs, true).unwrap();
        assert_eq!(found.iter().map(|c| c.mods.clone()).collect::<Vec<_>>(), vec![vec!["A_P.pak", "B_P.pak"]]);
    }

    #[test]
    fn the_plain_and_the_located_forms_are_kept_apart() {
        let m = memo();
        m.pak("A_P.pak", &["x.uasset"]);
        m.pak("B_P.pak", &["x.uasset"]);
        let plain_form = || m.find(&plain_dirs(&[m.tilde.clone()]), false);
        assert_eq!(plain_form(), vec![c("x.uasset", &["A_P.pak", "B_P.pak"])]);
        assert_eq!(m.scan()[0].winner.as_deref(), Some("B_P.pak"));
        assert_eq!(plain_form(), vec![c("x.uasset", &["A_P.pak", "B_P.pak"])]);
    }

    // --- bugfix-A2-pak-scan.test.js: paks the engine mounts are scanned ------------

    #[test]
    fn engine_mounted_paks_are_scanned_and_engine_packs_skipped() {
        let t = test_core();
        let paks = crate::pjoin!(&t.root_str(), "HumanitZ", "Content", "Paks");
        let mods = np::join2(&paks, "~mods");
        make_pak(&mods, "A_P.pak");
        make_pak(&mods, "B_P.PAK");
        let read = stub(&[("A_P.pak", &["/Game/Items/Sword.uasset"]), ("B_P.PAK", &["/Game/Items/Sword.uasset"])]);
        assert_eq!(plain(&t, &[&mods], &read), vec![c("/Game/Items/Sword.uasset", &["A_P.pak", "B_P.PAK"])]);

        make_pak(&paks, "GlobalLoot_P.pak");
        make_pak(&paks, "Other_P.pak");
        let read = stub(&[("GlobalLoot_P.pak", &["/Game/Items/Sword.uasset"]), ("Other_P.pak", &["/Game/Items/Sword.uasset"])]);
        assert_eq!(plain(&t, &[&paks], &read), vec![c("/Game/Items/Sword.uasset", &["GlobalLoot_P.pak", "Other_P.pak"])]);

        let t = test_core();
        let paks = crate::pjoin!(&t.root_str(), "HumanitZ", "Content", "Paks");
        let mods = np::join2(&paks, "~mods");
        make_pak(&mods, "GlobalLootTweaks_P.pak");
        make_pak(&mods, "pakchunk99-MyMod_P.pak");
        make_pak(&paks, "pakchunk0-WindowsNoEditor.pak");
        make_pak(&paks, "global.pak");
        make_pak(&paks, "pakchunk99-WindowsNoEditor_P.pak");
        let sword: &[&str] = &["/Game/Items/Sword.uasset"];
        let read = stub(&[
            ("GlobalLootTweaks_P.pak", sword),
            ("pakchunk99-MyMod_P.pak", sword),
            ("pakchunk0-WindowsNoEditor.pak", sword),
            ("global.pak", sword),
        ]);
        let out = plain(&t, &[&mods, &paks], &read);
        assert_eq!(out.len(), 1);
        let mut names = out[0].mods.clone();
        names.sort();
        assert_eq!(names, vec!["GlobalLootTweaks_P.pak", "pakchunk99-MyMod_P.pak"]);

        let read = stub(&[("pakchunk0-WindowsNoEditor.pak", sword), ("pakchunk99-MyMod_P.pak", sword), ("pakchunk99-WindowsNoEditor_P.pak", sword)]);
        let out = plain(&t, &[&paks, &mods], &read);
        let mut names = out[0].mods.clone();
        names.sort();
        assert_eq!(names, vec!["pakchunk99-MyMod_P.pak", "pakchunk99-WindowsNoEditor_P.pak"]);
    }

    #[test]
    fn asset_paths_that_differ_only_in_case_are_one_resource() {
        let t = test_core();
        let d = t.root_str();
        make_pak(&d, "A_P.pak");
        make_pak(&d, "D_P.pak");
        let read = stub(&[("A_P.pak", &["/Game/Items/Sword.uasset"]), ("D_P.pak", &["/Game/items/sword.uasset"])]);
        // The first-seen spelling is kept for display.
        assert_eq!(plain(&t, &[&d], &read), vec![c("/Game/Items/Sword.uasset", &["A_P.pak", "D_P.pak"])]);
    }

    // --- mods-nested-paks.test.js: folders under Content/Paks --------------------

    #[test]
    fn the_real_winner_across_folders() {
        let t = test_core();
        let game = np::join2(&t.root_str(), "HumanitZ");
        let paks = crate::pjoin!(&game, "HumanitZ", "Content", "Paks");
        let touch = |rel: &str, content: &str| {
            let full = np::join2(&paks, rel);
            fs::create_dir_all(np::dirname(&full)).unwrap();
            fs::write(&full, content).unwrap();
        };
        touch("pakchunk0-WindowsNoEditor.pak", "BASE");
        touch("~mods/A_P.pak", "Game/Shared.uasset");
        touch("mods/B_P.pak", "Game/Shared.uasset");
        let read = |p: &str| -> Result<Vec<String>> { Ok(vec![fs::read_to_string(p)?]) };
        let all = crate::steam::all_paks_paths(&game);
        assert_eq!(plain(&t, &all.iter().map(String::as_str).collect::<Vec<_>>(), &read), vec![c("Game/Shared.uasset", &["A_P.pak", "B_P.pak"])]);
        // B sorts after A by name, but ~mods loads after Paks/mods/: A is what the game uses.
        let out = find_conflicts_with(&t.log, &list_paks_dirs(&game), true, &read, None).unwrap();
        assert_eq!((out[0].winner.as_deref(), out[0].dirs.clone(), out[0].can_win.clone()), (Some("A_P.pak"), Some(vec!["~mods".into(), "mods".into()]), Some(vec![])));
    }

    #[test]
    fn scan_without_a_game_path_finds_nothing_and_with_one_logs_the_count() {
        let t = test_core();
        t.config.remove("gamePath").unwrap();
        assert!(scan(&t).unwrap().is_empty());
        let game = np::join2(&t.root_str(), "Game");
        let mods = crate::pjoin!(&game, "HumanitZ", "Content", "Paks", "~mods");
        make_pak(&mods, "A_P.pak");
        t.config.set("gamePath", serde_json::json!(game)).unwrap();
        // The fake bytes parse as no resources at all: no false conflicts.
        assert!(scan(&t).unwrap().is_empty());
        assert!(crate::test_util::log_text(&t).contains("Conflict scan complete: 0 conflicts found across 2 directories"));
    }
}
