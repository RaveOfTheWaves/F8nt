//! Logbook files: viewing, renaming, and rotating, with a catalog of previous logs.
//!
//! The active log is the ADIF file F8nt appends to. Rotating moves it into `logbooks/`
//! beside it and starts a new one; `logbooks.json` records where each previous log was
//! last put, so it is still listed (as missing) if the file is later moved away.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::adif::parse_adif_records;

pub const ARCHIVE_DIR: &str = "logbooks";
pub const CATALOG_NAME: &str = "logbooks.json";
const HEADER: &[u8] = b"F8nt ADIF Log\n<ADIF_VER:5>3.1.4 <PROGRAMID:4>F8nt <EOH>\n";

/// A previous (rotated-out) log, as recorded in the catalog.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Archived {
    /// Last known location.
    pub path: PathBuf,
    pub created: String,
    pub rotated: String,
    /// QSO count when last seen, so a missing file still says what it held.
    pub qsos: usize,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Catalog {
    previous: Vec<Archived>,
}

/// One row of the logbook list.
#[derive(Debug, Clone)]
pub struct LogInfo {
    pub path: PathBuf,
    pub name: String,
    pub created: String,
    /// `None` for the active log.
    pub rotated: Option<String>,
    pub qsos: usize,
    /// The file is no longer at its recorded location.
    pub missing: bool,
}

#[derive(Debug, Clone, Default)]
pub struct QsoRow {
    /// Made under a callsign that is not the operator's own.
    pub other_call: bool,
    pub date: String,
    pub time: String,
    pub call: String,
    pub band: String,
    pub mode: String,
    pub sent: String,
    pub rcvd: String,
    pub grid: String,
}

fn today() -> String {
    Utc::now().format("%Y-%m-%d").to_string()
}

/// Directory holding the active log.
fn log_dir(active: &Path) -> PathBuf {
    match active.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn catalog_path(active: &Path) -> PathBuf {
    log_dir(active).join(CATALOG_NAME)
}

fn records(path: &Path) -> std::io::Result<Vec<HashMap<String, String>>> {
    Ok(parse_adif_records(&String::from_utf8_lossy(&fs::read(path)?)))
}

/// QSOs in a log, newest first.
pub fn read_qsos(path: &Path) -> std::io::Result<Vec<QsoRow>> {
    let mut out: Vec<QsoRow> = records(path)?
        .into_iter()
        .map(|r| {
            let get = |k: &str| r.get(k).cloned().unwrap_or_default();
            QsoRow {
                other_call: r.get("OPERATOR").is_some_and(|o| !o.is_empty()),
                date: get("QSO_DATE"),
                time: get("TIME_ON"),
                call: get("CALL"),
                band: get("BAND").to_ascii_uppercase(),
                mode: r.get("SUBMODE").cloned().unwrap_or_else(|| get("MODE")),
                sent: get("RST_SENT"),
                rcvd: get("RST_RCVD"),
                grid: get("GRIDSQUARE"),
            }
        })
        .collect();
    // Stable sort keeps file order for equal times; hand-added records land in date order.
    out.sort_by(|a, b| (&a.date, &a.time).cmp(&(&b.date, &b.time)));
    out.reverse();
    Ok(out)
}

/// When a log was started (UTC `YYYY-MM-DD`): the earlier of the file's creation and its
/// first QSO, since copying a file resets its creation time.
pub fn created_date(path: &Path) -> String {
    let file = fs::metadata(path)
        .and_then(|m| m.created().or_else(|_| m.modified()))
        .ok()
        .map(|t| DateTime::<Utc>::from(t).format("%Y-%m-%d").to_string());
    let first_qso = records(path).ok().and_then(|recs| {
        recs.iter()
            .filter_map(|r| r.get("QSO_DATE"))
            .filter(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
            .map(|d| format!("{}-{}-{}", &d[0..4], &d[4..6], &d[6..8]))
            .min()
    });
    [file, first_qso].into_iter().flatten().min().unwrap_or_else(today)
}

fn has_date_prefix(stem: &str) -> bool {
    let b = stem.as_bytes();
    b.len() >= 10
        && b[..10].iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        })
}

fn stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "f8nt".into())
}

fn extension(path: &Path) -> String {
    path.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "adi".into())
}

/// Suggested name (no extension) for an existing log: its creation date, then its name.
pub fn dated_name(path: &Path) -> String {
    let s = stem(path);
    let base = if has_date_prefix(&s) { s[10..].trim_start_matches(['-', '_', ' ']) } else { &s };
    let base = if base.is_empty() { "f8nt" } else { base };
    format!("{}-{base}", created_date(path))
}

/// `dir/name.ext`, adding `-2`, `-3`… until the name is free.
fn free_path(dir: &Path, name: &str, ext: &str) -> PathBuf {
    let mut path = dir.join(format!("{name}.{ext}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{name}-{n}.{ext}"));
        n += 1;
    }
    path
}

/// Suggested name (no extension) for a new log started today.
pub fn new_log_name(active: &Path) -> String {
    stem(&free_path(&log_dir(active), &format!("{}-f8nt", today()), "adi"))
}

/// A typed name as a file in `dir`, keeping the log's extension.
fn named(dir: &Path, name: &str, ext: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    let name = name.strip_suffix(&format!(".{ext}")).unwrap_or(name);
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return Err("name must be a plain file name (no / and no leading dot)".into());
    }
    Ok(dir.join(format!("{name}.{ext}")))
}

fn load_catalog(active: &Path) -> Result<Catalog, String> {
    let path = catalog_path(active);
    match fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| {
            let _ = crate::fsutil::keep_bad_copy(&path);
            format!("{} is unreadable ({e}); fix or remove it first", path.display())
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Catalog::default()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

fn save_catalog(active: &Path, catalog: &Catalog) -> Result<(), String> {
    let path = catalog_path(active);
    let data = serde_json::to_vec_pretty(catalog).map_err(|e| e.to_string())?;
    crate::fsutil::write_atomic(&path, &data, false)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// The active log followed by previous ones, newest first.
pub fn list(active: &Path) -> (Vec<LogInfo>, Option<String>) {
    let info = |path: &Path, created: String, rotated: Option<String>, last: usize| {
        let count = records(path).map(|r| r.len());
        LogInfo {
            path: absolute(path),
            name: stem(path),
            created,
            qsos: *count.as_ref().unwrap_or(&last),
            // A log with no QSO yet may not have been written; that is not "missing".
            missing: rotated.is_some() && !path.is_file(),
            rotated,
        }
    };
    let mut out = vec![info(active, created_date(active), None, 0)];
    match load_catalog(active) {
        Ok(c) => {
            out.extend(c.previous.iter().rev().map(|a| {
                info(&a.path, a.created.clone(), Some(a.rotated.clone()), a.qsos)
            }));
            (out, None)
        }
        Err(e) => (out, Some(e)),
    }
}

/// Create an empty log; never touches an existing file.
fn create_log(path: &Path) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(HEADER)?;
    f.sync_all()
}

fn move_file(from: &Path, to: &Path) -> Result<(), String> {
    if to.exists() {
        return Err(format!("{} already exists", to.display()));
    }
    fs::rename(from, to).map_err(|e| format!("cannot move {} to {}: {e}", from.display(), to.display()))
}

/// Rename a log (the active one, or a previous one) within its directory. Returns the new path.
pub fn rename(active: &Path, target: &Path, new_name: &str) -> Result<PathBuf, String> {
    let is_active = absolute(active) == absolute(target);
    let dir = log_dir(target);
    let new = named(&dir, new_name, &extension(target))?;
    if absolute(&new) == absolute(target) {
        return Err("name unchanged".into());
    }
    if new.exists() {
        return Err(format!("{} already exists", new.display()));
    }
    if is_active {
        if target.exists() {
            move_file(target, &new)?;
        } else {
            create_log(&new).map_err(|e| format!("cannot create {}: {e}", new.display()))?;
        }
        return Ok(new);
    }
    let mut catalog = load_catalog(active)?;
    let entry = catalog
        .previous
        .iter_mut()
        .find(|a| absolute(&a.path) == absolute(target))
        .ok_or("that log is not in the catalog")?;
    if !target.is_file() {
        return Err(format!("file is missing (last at {})", target.display()));
    }
    move_file(target, &new)?;
    entry.path = absolute(&new);
    if let Err(e) = save_catalog(active, &catalog) {
        let _ = fs::rename(&new, target);
        return Err(e);
    }
    Ok(new)
}

/// Move the active log into the archive and start `new_name`. Returns (archived, new active).
/// Nothing is changed if any step fails.
pub fn rotate(active: &Path, new_name: &str) -> Result<(PathBuf, PathBuf), String> {
    let qsos = records(active).map(|r| r.len()).unwrap_or(0);
    if qsos == 0 {
        return Err("the current log has no QSOs yet; nothing to rotate".into());
    }
    let dir = log_dir(active);
    let new = named(&dir, new_name, "adi")?;
    if new.exists() && absolute(&new) != absolute(active) {
        return Err(format!("{} already exists", new.display()));
    }
    let mut catalog = load_catalog(active)?;
    let archive_dir = dir.join(ARCHIVE_DIR);
    fs::create_dir_all(&archive_dir).map_err(|e| format!("cannot create {}: {e}", archive_dir.display()))?;
    let created = created_date(active);
    let name = if has_date_prefix(&stem(active)) { stem(active) } else { dated_name(active) };
    let archived = free_path(&archive_dir, &name, &extension(active));
    move_file(active, &archived)?;
    let undo = |e: String| {
        let _ = fs::rename(&archived, active);
        e
    };
    create_log(&new).map_err(|e| undo(format!("cannot create {}: {e}", new.display())))?;
    catalog.previous.push(Archived { path: absolute(&archived), created, rotated: today(), qsos });
    if let Err(e) = save_catalog(active, &catalog) {
        let _ = fs::remove_file(&new);
        return Err(undo(e));
    }
    Ok((archived, new))
}

/// A special event, as named by its log (`20261227-event-NAME[-as-CALL].adi`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub name: String,
    /// The callsign to use on the air, if not our own.
    pub call: Option<String>,
}

pub fn activation_event(path: &Path) -> Option<Event> {
    let s = stem(path);
    // A rotated log may carry a second date in front.
    let s = if has_date_prefix(&s) { &s[11..] } else { s.as_str() };
    let (date, rest) = (s.get(..8)?, s.get(8..)?.strip_prefix("-event-")?);
    if !date.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut parts = rest.split('-');
    let name = event_name(parts.next()?)?;
    // A file name cannot hold the `/` of a compound call: it is written `_`.
    let call = if parts.next() == Some("as") { parts.next().and_then(|c| event_call(&c.replace('_', "/"))) } else { None };
    Some(Event { name, call })
}

/// An event name that can sit in a file name, upper-cased.
pub fn event_name(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_uppercase();
    ((1..=16).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric())).then_some(s)
}

/// A callsign FT8 can send as such: a one or two character prefix, a digit and one
/// to three letters (1x1 calls included). Others would go out as truncated free text.
pub fn standard_call(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_uppercase();
    let letters = s.chars().rev().take_while(|c| c.is_ascii_alphabetic()).count();
    let head = &s[..s.len().saturating_sub(letters)];
    let prefix = head.get(..head.len().checked_sub(1)?)?;
    let ok = s.is_ascii()
        && (1..=3).contains(&letters)
        && head.ends_with(|c: char| c.is_ascii_digit())
        && (1..=2).contains(&prefix.len())
        && prefix.chars().all(|c| c.is_ascii_alphanumeric())
        && prefix.chars().any(|c| c.is_ascii_alphabetic());
    ok.then_some(s)
}

/// A callsign an event can be run on: [`standard_call`], or a compound one such as
/// `W1AW/0KS` with a standard call on one side of the `/`.
pub fn event_call(s: &str) -> Option<String> {
    if let Some(call) = standard_call(s) {
        return Some(call);
    }
    let s = s.trim().to_ascii_uppercase();
    let (a, b) = s.split_once('/')?;
    let short = |p: &str| (1..=4).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric());
    let ok = s.len() <= 11 && ((standard_call(a).is_some() && short(b)) || (short(a) && standard_call(b).is_some()));
    ok.then_some(s)
}

/// A US 1x1 special event call, such as `W6A`.
pub fn is_one_by_one(call: &str) -> bool {
    let b = call.as_bytes();
    b.len() == 3 && matches!(b[0], b'K' | b'N' | b'W') && b[1].is_ascii_digit() && b[2].is_ascii_alphabetic()
}

/// The park reference in an activation log's name (`…-pota-US-1234.adi`).
pub fn activation_ref(path: &Path) -> Option<String> {
    let s = stem(path);
    let mut parts = s.split_once("pota-")?.1.split('-');
    park_ref(&format!("{}-{}", parts.next()?, parts.next()?))
}

/// A POTA park reference such as `US-1234`, upper-cased.
pub fn park_ref(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_uppercase();
    let (program, number) = s.split_once('-')?;
    let ok = (1..=4).contains(&program.len())
        && program.chars().all(|c| c.is_ascii_alphanumeric())
        && (4..=5).contains(&number.len())
        && number.chars().all(|c| c.is_ascii_digit());
    ok.then_some(s)
}

/// Put the archived log `previous` back at `home` and archive the active one
/// (an active log without a QSO is removed instead).
pub fn restore(active: &Path, previous: &Path, home: &Path) -> Result<(), String> {
    if !previous.is_file() {
        return Err(format!("file is missing (last at {})", previous.display()));
    }
    if home.exists() {
        return Err(format!("{} already exists", home.display()));
    }
    let mut catalog = load_catalog(active)?;
    let qsos = records(active).map(|r| r.len()).unwrap_or(0);
    let created = created_date(active);
    move_file(previous, home)?;
    catalog.previous.retain(|a| absolute(&a.path) != absolute(previous));
    if qsos > 0 {
        let archive_dir = log_dir(active).join(ARCHIVE_DIR);
        let archived = free_path(&archive_dir, &stem(active), &extension(active));
        if let Err(e) = fs::create_dir_all(&archive_dir).map_err(|e| e.to_string()).and_then(|()| move_file(active, &archived)) {
            let _ = fs::rename(home, previous);
            return Err(e);
        }
        catalog.previous.push(Archived { path: absolute(&archived), created, rotated: today(), qsos });
    } else {
        let _ = fs::remove_file(active);
    }
    save_catalog(active, &catalog)
}

/// Create an empty log for `name` beside `active` without touching the active one.
pub fn create_beside(active: &Path, name: &str) -> Result<PathBuf, String> {
    let new = named(&log_dir(active), name, "adi")?;
    create_log(&new).map_err(|e| format!("cannot create {}: {e}", new.display()))?;
    Ok(new)
}

/// The day an activation log was started (`YYYY-MM-DD`), from its name.
pub fn activation_day(path: &Path) -> Option<String> {
    let s = stem(path);
    let s = if has_date_prefix(&s) { &s[11..] } else { s.as_str() };
    let d = s.get(..8).filter(|d| d.bytes().all(|b| b.is_ascii_digit()))?;
    Some(format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..]))
}

/// Earlier activation logs, newest first: those in the catalog and any left
/// beside the active log.
pub fn activations(active: &Path) -> Vec<PathBuf> {
    let (logs, _) = list(active);
    let mut found: Vec<PathBuf> = logs.into_iter().map(|l| l.path).collect();
    if let Ok(dir) = fs::read_dir(log_dir(active)) {
        found.extend(dir.flatten().map(|e| absolute(&e.path())).filter(|p| p.extension().is_some_and(|x| x == "adi")));
    }
    let current = absolute(active);
    found.retain(|p| {
        *p != current && p.is_file() && (activation_ref(p).is_some() || activation_event(p).is_some())
    });
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    found.sort_by_key(|p| std::cmp::Reverse((activation_day(p), modified(p), p.clone())));
    found.dedup();
    found
}

/// Make the earlier log `target` the active one again. The log that was active
/// moves to the archive if it has contacts. Returns (where it went, new active).
pub fn resume(active: &Path, target: &Path) -> Result<(Option<PathBuf>, PathBuf), String> {
    if !target.is_file() {
        return Err(format!("file is missing (last at {})", target.display()));
    }
    let mut catalog = load_catalog(active)?;
    let dir = log_dir(active);
    let new = if absolute(&log_dir(target)) == absolute(&dir) {
        target.to_path_buf()
    } else {
        let s = stem(target);
        let name = if has_date_prefix(&s) { &s[11..] } else { s.as_str() };
        free_path(&dir, name, "adi")
    };
    let moved = absolute(&new) != absolute(target);
    if moved {
        move_file(target, &new)?;
    }
    let undo = |e: String| {
        if moved {
            let _ = fs::rename(&new, target);
        }
        e
    };
    catalog.previous.retain(|a| absolute(&a.path) != absolute(target));
    let qsos = records(active).map(|r| r.len()).unwrap_or(0);
    let mut archived = None;
    if qsos > 0 {
        let archive_dir = dir.join(ARCHIVE_DIR);
        fs::create_dir_all(&archive_dir).map_err(|e| undo(format!("cannot create {}: {e}", archive_dir.display())))?;
        let created = created_date(active);
        let to = free_path(&archive_dir, &stem(active), &extension(active));
        move_file(active, &to).map_err(undo)?;
        catalog.previous.push(Archived { path: absolute(&to), created, rotated: today(), qsos });
        archived = Some(to);
    }
    if let Err(e) = save_catalog(active, &catalog) {
        if let Some(to) = &archived {
            let _ = fs::rename(to, active);
        }
        return Err(undo(e));
    }
    Ok((archived, new))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log_with(dir: &Path, name: &str, calls: &[(&str, &str)]) -> PathBuf {
        let p = dir.join(name);
        let mut s = String::from_utf8(HEADER.to_vec()).unwrap();
        for (call, date) in calls {
            s.push_str(&format!("<CALL:{}>{call} <QSO_DATE:8>{date} <EOR>\n", call.len()));
        }
        fs::write(&p, s).unwrap();
        p
    }

    #[test]
    fn default_name_is_prefixed_with_the_creation_date_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = log_with(dir.path(), "f8nt.adi", &[("K1ABC", "20200305"), ("K2DEF", "20200301")]);
        assert_eq!(dated_name(&p), "2020-03-01-f8nt");
        let p = log_with(dir.path(), "2019-01-01-pota.adi", &[("K1ABC", "20200301")]);
        assert_eq!(dated_name(&p), "2020-03-01-pota");
        assert_eq!(read_qsos(&dir.path().join("f8nt.adi")).unwrap()[0].call, "K1ABC", "newest first");
    }

    #[test]
    fn rotate_archives_and_records_the_old_log() {
        let dir = tempfile::tempdir().unwrap();
        let active = log_with(dir.path(), "f8nt.adi", &[("K1ABC", "20200301")]);
        let (archived, new) = rotate(&active, "2020-04-01-f8nt").unwrap();
        assert_eq!(archived, dir.path().join("logbooks/2020-03-01-f8nt.adi"));
        assert_eq!(new, dir.path().join("2020-04-01-f8nt.adi"));
        assert!(!active.exists() && archived.is_file());
        assert!(read_qsos(&new).unwrap().is_empty());
        assert!(rotate(&new, "again").is_err(), "an empty log is not rotated");

        let (logs, err) = list(&new);
        assert!(err.is_none());
        assert_eq!(logs.len(), 2);
        assert_eq!((logs[1].qsos, logs[1].missing, logs[1].created.as_str()), (1, false, "2020-03-01"));

        // Moved away by hand: still listed with its last known location and count.
        fs::rename(&archived, dir.path().join("elsewhere.adi")).unwrap();
        let (logs, _) = list(&new);
        assert_eq!((logs[1].qsos, logs[1].missing), (1, true));
        assert_eq!(logs[1].path, absolute(&archived));
    }

    #[test]
    fn rename_never_overwrites_and_updates_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let active = log_with(dir.path(), "f8nt.adi", &[("K1ABC", "20200301")]);
        let other = log_with(dir.path(), "keep.adi", &[("K9ZZZ", "20200301")]);
        assert!(rename(&active, &active, "keep").is_err());
        assert!(rename(&active, &active, "../up").is_err());
        assert!(rename(&active, &active, " ").is_err());
        assert_eq!(read_qsos(&other).unwrap()[0].call, "K9ZZZ");

        let (archived, new) = rotate(&active, "next").unwrap();
        let renamed = rename(&new, &archived, "field-day.adi").unwrap();
        assert_eq!(renamed, dir.path().join("logbooks/field-day.adi"));
        assert_eq!(list(&new).0[1].path, absolute(&renamed));
    }

    #[test]
    fn a_damaged_catalog_stops_rotation_and_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let active = log_with(dir.path(), "f8nt.adi", &[("K1ABC", "20200301")]);
        fs::write(catalog_path(&active), "{oops").unwrap();
        assert!(rotate(&active, "next").is_err());
        assert!(active.is_file() && !dir.path().join("next.adi").exists());
        assert_eq!(fs::read_to_string(catalog_path(&active)).unwrap(), "{oops");
        assert!(list(&active).1.is_some());
    }
}
