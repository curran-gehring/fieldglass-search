pub mod watch;
use anyhow::{Result, bail};
use half::f16;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};
use walkdir::WalkDir;

use crate::content::{self, Sample};
use crate::model::{DIMENSIONS, Model};

const VERSION: i64 = 1;
const MIN_MEDIA: f32 = 0.62;

#[derive(Serialize, Clone)]
pub struct Match {
    path: String,
    start_ms: Option<u64>,
    reason: String,
    location: String,
}

#[derive(Serialize, PartialEq, Eq)]
pub struct Source {
    pub path: String,
    pub files: i64,
    pub indexed_passages: i64,
    pub photos: i64,
    pub recording_moments: i64,
    pub limited_files: i64,
    pub last_complete_walk: Option<i64>,
    pub directories_seen: i64,
    pub eligible_files_seen: i64,
    pub scan_issue: Option<String>,
    pub retry_at: Option<i64>,
    pub live_updates: Option<String>,
    pub pending_changes: i64,
}

#[derive(Serialize, PartialEq, Eq)]
pub struct Status {
    pub folders: Vec<Source>,
    pub index_bytes: u64,
    pub model_bytes: u64,
    pub last_job: String,
}

#[derive(Default)]
struct WalkReport {
    directories: i64,
    eligible: i64,
    failures: usize,
    first_error: String,
}

impl WalkReport {
    fn failed(&mut self, error: impl std::fmt::Display) {
        self.failures += 1;
        if self.failures == 1 {
            self.first_error = error.to_string();
        }
    }

    fn check(&self) -> Result<()> {
        if self.failures > 0 {
            bail!(
                "{} traversal errors. First: {}",
                self.failures,
                self.first_error
            );
        }
        Ok(())
    }
}

pub struct Index {
    pub profile: PathBuf,
    model: Arc<Mutex<Model>>,
}

pub fn normalize(path: &Path) -> String {
    let value = display_path(path);
    if cfg!(windows) {
        value.to_lowercase()
    } else {
        value
    }
}
fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        let text = text.replace('/', "\\");
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{}", unc)
        } else if let Some(drive) = text.strip_prefix(r"\\?\") {
            drive.to_owned()
        } else {
            text
        }
    } else {
        text.into_owned()
    }
}

fn scope_bounds(scope: &Path) -> (String, String) {
    if scope.as_os_str().is_empty() {
        return (String::new(), String::new());
    }
    let raw = normalize(scope);
    let prefix = raw.trim_end_matches(std::path::MAIN_SEPARATOR);
    let low = format!("{prefix}{}", std::path::MAIN_SEPARATOR);
    let high = format!(
        "{prefix}{}",
        char::from_u32(std::path::MAIN_SEPARATOR as u32 + 1).unwrap()
    );
    (low, high)
}

pub fn valid_scope(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        && !normalize(path).starts_with(r"\\.\")
}

fn skipped(entry: &walkdir::DirEntry) -> bool {
    if entry.depth() == 0 {
        return false;
    }
    if entry.file_type().is_dir() && excluded_dir(&entry.file_name().to_string_lossy()) {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if entry
            .metadata()
            .is_ok_and(|m| m.file_attributes() & 0x400 != 0)
        {
            return true;
        }
    }
    entry.file_type().is_symlink()
}

fn excluded_dir(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | ".venv"
            | "venv"
            | "node_modules"
            | "__pycache__"
            | ".cache"
            | ".gradle"
            | "appdata"
            | "system volume information"
            | "$recycle.bin"
    )
}

fn owner_file(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with("~$"))
}

fn declared_category(path: &Path) -> Option<&'static str> {
    if owner_file(path) {
        return None;
    }
    let ext = content::extension(path);
    content::category(&ext).or_else(|| match ext.as_str() {
        "ai" | "ait" | "psd" | "psb" | "eps" | "indd" | "idml" | "svg" | "cdr" | "afdesign"
        | "afphoto" => Some("Design"),
        _ => None,
    })
}

fn time_ns(meta: &fs::Metadata) -> Result<i64> {
    let nanos = match meta.modified()?.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    Ok(nanos.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
}

fn encode(vector: &[f32]) -> Vec<u8> {
    vector
        .iter()
        .flat_map(|&sample| f16::from_f32(sample).to_le_bytes())
        .collect()
}

fn cosine(vector: &[u8], query: &[f32]) -> f32 {
    if vector.len() != DIMENSIONS * 2 {
        return 0.0;
    }
    vector
        .chunks_exact(2)
        .zip(query)
        .map(|(b, q)| f16::from_le_bytes([b[0], b[1]]).to_f32() * q)
        .sum()
}

impl Index {
    pub fn open(profile: PathBuf) -> Result<Arc<Self>> {
        fs::create_dir_all(&profile)?;
        let model = Arc::new(Mutex::new(Model::new(profile.join("gemma2"))));
        let index = Arc::new(Self { profile, model });
        index.connect()?.execute_batch("
            PRAGMA auto_vacuum=INCREMENTAL;
            PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS roots(path TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS files(path TEXT PRIMARY KEY,root TEXT NOT NULL REFERENCES roots(path) ON DELETE CASCADE,
                category TEXT NOT NULL,mtime INTEGER NOT NULL,size INTEGER NOT NULL,note TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS files_root ON files(root);
            CREATE TABLE IF NOT EXISTS passages(id INTEGER PRIMARY KEY,path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
                name TEXT NOT NULL,location TEXT NOT NULL,body TEXT NOT NULL,vector BLOB);
            CREATE INDEX IF NOT EXISTS passages_path ON passages(path);
            CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(name,body,content='passages',content_rowid='id',
                tokenize='unicode61 remove_diacritics 2');
            CREATE TRIGGER IF NOT EXISTS passage_add AFTER INSERT ON passages BEGIN
                INSERT INTO fts(rowid,name,body) VALUES(new.id,new.name,new.body); END;
            CREATE TRIGGER IF NOT EXISTS passage_remove AFTER DELETE ON passages BEGIN
                INSERT INTO fts(fts,rowid,name,body) VALUES('delete',old.id,old.name,old.body); END;
            CREATE TABLE IF NOT EXISTS media_moments(path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
                kind TEXT NOT NULL,start_ms INTEGER NOT NULL,end_ms INTEGER NOT NULL,vector BLOB NOT NULL,
                location TEXT NOT NULL DEFAULT '',PRIMARY KEY(path,kind,start_ms)) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS media_progress(path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
                kind TEXT NOT NULL,version INTEGER NOT NULL,completed INTEGER NOT NULL,PRIMARY KEY(path,kind)) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS rust_text_vectors(id INTEGER PRIMARY KEY REFERENCES passages(id) ON DELETE CASCADE,vector BLOB NOT NULL);
            CREATE TABLE IF NOT EXISTS rust_index_state(id INTEGER PRIMARY KEY CHECK(id=1), status TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS rust_index_requests(path TEXT PRIMARY KEY REFERENCES roots(path) ON DELETE CASCADE);
            CREATE INDEX IF NOT EXISTS files_path_live ON files(path COLLATE FIELDGLASS_PATH);
            CREATE TABLE IF NOT EXISTS watch_queue(
                path TEXT PRIMARY KEY,root TEXT NOT NULL REFERENCES roots(path) ON DELETE CASCADE,
                revision INTEGER NOT NULL, due INTEGER NOT NULL, force INTEGER NOT NULL, attempts INTEGER DEFAULT 0);
            CREATE INDEX IF NOT EXISTS watch_due ON watch_queue(due);
            CREATE TABLE IF NOT EXISTS watch_state(
                root TEXT PRIMARY KEY REFERENCES roots(path) ON DELETE CASCADE,
                mode TEXT NOT NULL, heartbeat INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS rust_coverage(
                path TEXT PRIMARY KEY REFERENCES roots(path) ON DELETE CASCADE,
                last_ok INTEGER, next_check INTEGER NOT NULL DEFAULT 0, issue TEXT,
                directories INTEGER NOT NULL DEFAULT 0, eligible INTEGER NOT NULL DEFAULT 0,
                refresh INTEGER NOT NULL DEFAULT 0, retry INTEGER NOT NULL DEFAULT 0,
                job_issue TEXT);
            CREATE TABLE IF NOT EXISTS request_versions(path TEXT PRIMARY KEY REFERENCES roots(path) ON DELETE CASCADE, token INTEGER NOT NULL);
            CREATE TRIGGER IF NOT EXISTS audit_version AFTER UPDATE OF refresh ON rust_coverage WHEN NEW.refresh=1 BEGIN
                INSERT INTO request_versions VALUES(NEW.path,random()) ON CONFLICT(path) DO UPDATE SET token=excluded.token;
            END;
        ")?;
        // Serialize schema inspection and ALTER across watcher, audit and search processes.
        let mut db = index.connect()?;
        let connection = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let location = connection
            .query_row(
                "SELECT 1 FROM pragma_table_info('media_moments') WHERE name='location'",
                [],
                |_| Ok(true),
            )
            .optional()?;
        if location.is_none() {
            connection.execute(
                "ALTER TABLE media_moments ADD COLUMN location TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        connection.commit()?;
        Ok(index)
    }

    pub(crate) fn connect(&self) -> Result<Connection> {
        let db = Connection::open(self.profile.join("library.sqlite"))?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "recursive_triggers", true)?;
        db.create_collation("FIELDGLASS_PATH", |a, b| {
            if cfg!(windows) {
                a.to_lowercase().cmp(&b.to_lowercase())
            } else {
                a.cmp(b)
            }
        })?;
        Ok(db)
    }

    pub fn set_status(&self, message: &str) -> Result<()> {
        self.connect()?.execute(
            "INSERT OR REPLACE INTO rust_index_state VALUES (1,?)",
            [message],
        )?;
        Ok(())
    }

    pub(crate) fn roots(&self) -> Result<Vec<String>> {
        let db = self.connect()?;
        let mut statement = db.prepare("SELECT path FROM roots ORDER BY path")?;
        Ok(statement
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_folder(&self, directory: &Path) -> Result<String> {
        let scope = normalize(directory);
        let directory = Path::new(&scope);
        if !valid_scope(directory)
            || !directory.is_dir()
            || directory.starts_with(normalize(&self.profile))
        {
            bail!("Choose an accessible folder outside Fieldglass’s own data folder.");
        }
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let roots: Vec<String> = tx
            .prepare("SELECT path FROM roots")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for root in roots {
            if root != scope
                && (directory.starts_with(&root) || Path::new(&root).starts_with(directory))
            {
                bail!("The folder overlaps an existing indexed folder: {root}");
            }
        }
        tx.execute("INSERT OR IGNORE INTO roots VALUES (?)", [&scope])?;
        tx.execute(
            "INSERT OR REPLACE INTO request_versions VALUES(?,random())",
            [&scope],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO rust_index_requests VALUES (?)",
            [&scope],
        )?;
        tx.execute(
            "UPDATE rust_coverage SET next_check=0,retry=0 WHERE path=?",
            [&scope],
        )?;
        tx.commit()?;
        Ok(scope)
    }

    pub fn remove_folder(&self, directory: &Path) -> Result<()> {
        let db = self.connect()?;
        if db.execute("DELETE FROM roots WHERE path=?", [normalize(directory)])? != 0 {
            // The deletion is committed. Maintenance must not make a
            // successful removal look like a failure when readers are active.
            let _ = db
                .execute_batch("PRAGMA incremental_vacuum(1024); PRAGMA wal_checkpoint(PASSIVE);");
        }
        Ok(())
    }

    pub fn covers(&self, directory: &Path) -> Result<bool> {
        let scope = PathBuf::from(normalize(directory));
        Ok(self.roots()?.iter().any(|root| scope.starts_with(root)))
    }

    pub fn next_requested_folder(&self) -> Result<Option<String>> {
        Ok(self
            .connect()?
            .query_row(
                "SELECT r.path FROM roots r LEFT JOIN rust_coverage c ON c.path=r.path
                LEFT JOIN rust_index_requests j ON j.path=r.path
                WHERE (j.path IS NOT NULL OR c.refresh=1) AND coalesce(c.retry,0)<=unixepoch()
                ORDER BY c.retry IS NOT NULL AND c.retry>0, r.path LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn request_version(&self, path: &str) -> Result<Option<i64>> {
        Ok(self
            .connect()?
            .query_row(
                "SELECT token FROM request_versions WHERE path=?",
                [path],
                |r| r.get(0),
            )
            .optional()?)
    }

    #[cfg(test)]
    pub fn complete_request(&self, path: &str) -> Result<()> {
        self.finish_request(path, self.request_version(path)?)
    }

    pub fn finish_request(&self, path: &str, token: Option<i64>) -> Result<()> {
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<i64> = tx
            .query_row(
                "SELECT token FROM request_versions WHERE path=?",
                [path],
                |r| r.get(0),
            )
            .optional()?;
        if current != token {
            return Ok(());
        }
        tx.execute("DELETE FROM rust_index_requests WHERE path=?", [path])?;
        tx.execute(
            "UPDATE rust_coverage SET refresh=0,retry=0,job_issue=NULL WHERE path=?",
            [path],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn defer_request(&self, path: &str, error: &str) -> Result<()> {
        // Only registered roots own durable jobs. A scoped search must not
        // clear or delay the job for its parent.
        self.connect()?.execute("INSERT INTO rust_coverage(path,refresh,retry,job_issue)
            SELECT path,1,unixepoch()+300,?2 FROM roots WHERE path=?1
            ON CONFLICT(path) DO UPDATE SET refresh=1,retry=excluded.retry,job_issue=excluded.job_issue",
            params![path,error])?;
        Ok(())
    }

    pub fn due_roots(&self) -> Result<Vec<String>> {
        let db = self.connect()?;
        let mut query = db.prepare(
            "SELECT r.path FROM roots r LEFT JOIN rust_coverage c ON c.path=r.path
            WHERE coalesce(c.next_check,0)<=unixepoch() ORDER BY c.last_ok IS NOT NULL, r.path",
        )?;
        Ok(query
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn audit_root(&self, root: &str) -> Result<()> {
        // A crash leaves the check due. Only a complete traversal advances last_ok.
        let db = self.connect()?;
        if db.execute("INSERT INTO rust_coverage(path,issue) SELECT path,'Checking folders' FROM roots WHERE path=?1
            ON CONFLICT(path) DO UPDATE SET issue='Checking folders'", [root])? == 0 {return Ok(());}
        let mut report = WalkReport::default();
        let result = self
            .scan(
                root,
                Path::new(root),
                &AtomicBool::new(false),
                true,
                &mut report,
            )
            .and_then(|_| report.check());
        let issue = result.as_ref().err().map(|err| format!("{err:#}"));
        db.execute(
            "UPDATE rust_coverage SET
            last_ok=CASE WHEN ?2 IS NULL THEN unixepoch() ELSE last_ok END,
            next_check=unixepoch()+CASE WHEN ?2 IS NULL THEN 86400 ELSE 300 END,
            issue=?2,directories=?3,eligible=?4,refresh=1 WHERE path=?1",
            params![root, issue, report.directories, report.eligible],
        )?;
        result
    }

    pub fn scopes(&self, requested: &Path) -> Result<Vec<(String, PathBuf)>> {
        if requested.as_os_str().is_empty() {
            return Ok(Vec::new());
        }
        let original = PathBuf::from(display_path(requested));
        let scope = normalize(requested);
        let requested = PathBuf::from(&scope);
        if !valid_scope(&requested)
            || !requested.is_dir()
            || requested.starts_with(normalize(&self.profile))
        {
            return Ok(Vec::new());
        }
        let roots = self.roots()?;
        if let Some(root) = roots
            .iter()
            .find(|root| requested.starts_with(Path::new(root)))
        {
            let relative: PathBuf = original
                .components()
                .skip(Path::new(root).components().count())
                .collect();
            return Ok(vec![(root.clone(), Path::new(root).join(relative))]);
        }
        let covered: Vec<_> = roots
            .into_iter()
            .filter(|root| Path::new(root).starts_with(&requested))
            .map(|root| (root.clone(), PathBuf::from(root)))
            .collect();
        Ok(covered)
    }

    pub fn catalog(
        &self,
        root: &str,
        scope: &Path,
        closed: &AtomicBool,
    ) -> Result<(Vec<String>, Result<()>)> {
        let mut report = WalkReport::default();
        let paths = self.scan(root, scope, closed, false, &mut report)?;
        Ok((paths, report.check()))
    }

    // An explicit discovery pass may run alongside content extraction. Never
    // replace or prune a row another process could already be processing.
    pub fn discover(&self, root: &str, scope: &Path) -> Result<()> {
        let mut report = WalkReport::default();
        self.scan(root, scope, &AtomicBool::new(false), true, &mut report)?;
        report.check()
    }

    fn scan(
        &self,
        root: &str,
        scope: &Path,
        closed: &AtomicBool,
        additive: bool,
        report: &mut WalkReport,
    ) -> Result<Vec<String>> {
        let mut db = self.connect()?;
        let (low, high) = scope_bounds(scope);
        let mut known: HashMap<String, (String, i64, i64)> = {
            let mut query = db.prepare(
                "SELECT path,mtime,size FROM files WHERE root=?1 AND
                (path COLLATE FIELDGLASS_PATH >= ?2 AND path COLLATE FIELDGLASS_PATH < ?3)",
            )?;
            query
                .query_map(params![root, low, high], |r| {
                    let path: String = r.get(0)?;
                    Ok((normalize(Path::new(&path)), (path, r.get(1)?, r.get(2)?)))
                })?
                .collect::<rusqlite::Result<_>>()?
        };
        if !scope.is_dir() {
            bail!("Folder unavailable: {}", scope.display());
        }
        let mut checked = Instant::now();
        let profile = normalize(&self.profile);
        let mut paths = Vec::new();
        for entry in WalkDir::new(scope)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                !closed.load(Ordering::Relaxed)
                    && !skipped(entry)
                    && !Path::new(&normalize(entry.path())).starts_with(&profile)
            })
        {
            if closed.load(Ordering::Relaxed) {
                break;
            }
            if !additive && checked.elapsed() >= Duration::from_secs(2) {
                self.drain_changes(&db, closed, 4)?;
                checked = Instant::now();
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    report.failed(err);
                    continue;
                }
            };
            if entry.file_type().is_dir() {
                report.directories += 1;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let Some(kind) = declared_category(path) else {
                continue;
            };
            report.eligible += 1;
            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(err) => {
                    report.failed(err);
                    continue;
                }
            };
            let mtime = match time_ns(&metadata) {
                Ok(t) => t,
                Err(err) => {
                    report.failed(format!("{}: {err}", path.display()));
                    continue;
                }
            };
            let key = normalize(path);
            let prior = known.remove(&key);
            let key = display_path(path);
            if additive && prior.is_some() {
                continue;
            }
            let size = metadata.len() as i64;
            if let Some((old_path, old_mtime, old_size)) = &prior
                && *old_mtime == mtime
                && *old_size == size
                && (old_path == &key
                    || (scope != Path::new(root)
                        && Path::new(old_path).file_name() == path.file_name()))
            {
                if kind != "Design" {
                    paths.push((kind == "Media", size, old_path.clone()));
                }
                continue;
            }
            let name = path
                .file_stem()
                .and_then(|v| v.to_str())
                .unwrap_or_default();
            let tx = db.transaction()?;
            if let Some((old_path, _, _)) = &prior {
                tx.execute("DELETE FROM files WHERE path=?", [old_path])?;
            }
            let inserted = tx.execute(
                if additive {
                    "INSERT OR IGNORE INTO files VALUES(?,?,?,?,?,?)"
                } else {
                    "INSERT OR REPLACE INTO files VALUES(?,?,?,?,?,?)"
                },
                params![
                    key,
                    root,
                    kind,
                    mtime,
                    size,
                    if kind == "Design" {
                        ""
                    } else {
                        "Pending content"
                    }
                ],
            )?;
            if inserted == 0 || kind == "Design" {
                tx.commit()?;
                continue;
            }
            tx.execute(
                "INSERT INTO passages(path,name,location,body) VALUES(?,?,'','')",
                params![key, name],
            )?;
            tx.commit()?;
            paths.push((kind == "Media", size, key));
        }
        if closed.load(Ordering::Relaxed) {
            bail!("Folder scan interrupted");
        }
        if report.directories == 0 || !scope.is_dir() {
            bail!("Folder unavailable: {}", scope.display());
        }
        if !additive && report.failures == 0 {
            let tx = db.transaction()?;
            for (path, _, _) in known.into_values() {
                tx.execute("DELETE FROM files WHERE path=?", [path])?;
            }
            tx.commit()?;
        }
        paths.sort_unstable();
        Ok(paths.into_iter().map(|(_, _, path)| path).collect())
    }

    pub fn index_file(&self, path: &str, closed: &AtomicBool) -> Result<()> {
        // A reconnect can briefly overlap catalog repair and live writes.
        // Re-read the latest checkpoint on a fresh connection after contention.
        for delay in [50, 200, 800] {
            if closed.load(Ordering::Relaxed) {
                return Ok(());
            }
            match self.index_file_once(path, closed) {
                Err(e)
                    if matches!(
                        e.downcast_ref::<rusqlite::Error>()
                            .and_then(|err| err.sqlite_error_code()),
                        Some(
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        )
                    ) =>
                {
                    std::thread::sleep(Duration::from_millis(delay))
                }
                result => return result,
            }
        }
        self.index_file_once(path, closed)
    }

    fn index_file_once(&self, path: &str, closed: &AtomicBool) -> Result<()> {
        let path_on_disk = Path::new(path);
        let mut db = self.connect()?;
        let Some((category, mtime, size, note)) = db
            .query_row(
                "SELECT category,mtime,size,note FROM files WHERE path=?",
                [path],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(());
        };
        let metadata = fs::metadata(path_on_disk)?;
        if time_ns(&metadata)? != mtime || metadata.len() as i64 != size {
            return Ok(());
        }
        if (note == "Pending content" || note == "Text extraction failed") && category != "Media" {
            match content::passages(path_on_disk, size as u64, closed) {
                Ok(passages) if !closed.load(Ordering::Relaxed) => {
                    let tx = db.transaction()?;
                    for (label, content) in passages {
                        tx.execute(
                            "INSERT INTO passages(path,name,location,body) VALUES(?,'',?,?)",
                            params![path, label, content],
                        )?;
                    }
                    tx.execute("UPDATE files SET note='' WHERE path=?", [path])?;
                    tx.commit()?;
                }
                Err(_) if !closed.load(Ordering::Relaxed) => {
                    db.execute(
                        "UPDATE files SET note='Text extraction failed' WHERE path=?",
                        [path],
                    )?;
                }
                _ => {}
            }
        }
        if closed.load(Ordering::Relaxed) || !self.model.lock().unwrap().available() {
            return Ok(());
        }
        if category == "Media" {
            self.index_recording(&db, path, closed)?;
        } else if content::photo_candidate(path_on_disk) {
            self.index_photos(&db, path, closed)?;
        }
        Ok(())
    }

    fn checkpoint(db: &Connection, path: &str, kind: &str) -> Result<(bool, Option<u64>)> {
        let last = db
            .query_row(
                "SELECT version,completed FROM media_progress WHERE path=? AND kind=?",
                params![path, kind],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
            )
            .optional()?;
        if !matches!(last, Some((VERSION, _))) {
            db.execute(
                "DELETE FROM media_moments WHERE path=? AND kind=?",
                params![path, kind],
            )?;
            db.execute(
                "INSERT OR REPLACE INTO media_progress VALUES(?,?,?,0)",
                params![path, kind, VERSION],
            )?;
        }
        let at: Option<i64> = db.query_row(
            "SELECT max(start_ms) FROM media_moments WHERE path=? AND kind=?",
            params![path, kind],
            |r| r.get(0),
        )?;
        let at = at.and_then(|value| u64::try_from(value).ok());
        Ok((matches!(last, Some((VERSION, true))), at))
    }

    fn save_sample(&self, db: &Connection, path: &str, sample: Sample) -> Result<()> {
        let vector = self
            .model
            .lock()
            .unwrap()
            .media(sample.kind, &sample.bytes)?;
        db.execute("INSERT OR REPLACE INTO media_moments(path,kind,start_ms,end_ms,vector,location) VALUES(?,?,?,?,?,?)",
            params![path,sample.kind,i64::try_from(sample.start)?,i64::try_from(sample.end)?,encode(&vector),sample.location])?;
        Ok(())
    }

    fn index_recording(&self, db: &Connection, path: &str, closed: &AtomicBool) -> Result<()> {
        let (audio, a) = Self::checkpoint(db, path, "audio")?;
        let (video, v) = Self::checkpoint(db, path, "video")?;
        if audio && video {
            return Ok(());
        }
        content::recording(Path::new(path), closed, a, v, audio, video, |sample| {
            self.save_sample(db, path, sample)
        })?;
        if !closed.load(Ordering::Relaxed) {
            db.execute(
                "UPDATE media_progress SET completed=1 WHERE path=? AND kind IN ('audio','video')",
                [path],
            )?;
            db.execute("UPDATE files SET note='' WHERE path=?", [path])?;
        }
        Ok(())
    }

    fn index_photos(&self, db: &Connection, path: &str, closed: &AtomicBool) -> Result<()> {
        let (complete, ordinal) = Self::checkpoint(db, path, "photo")?;
        if complete {
            return Ok(());
        }
        content::photos(
            Path::new(path),
            ordinal,
            closed,
            |ordinal, error| {
                crate::append_log(
                    &self.profile,
                    &format!("Embedded image {ordinal} skipped: {error:#}"),
                );
            },
            |sample| self.save_sample(db, path, sample),
        )?;
        if !closed.load(Ordering::Relaxed) {
            db.execute(
                "UPDATE media_progress SET completed=1 WHERE path=? AND kind='photo'",
                [path],
            )?;
        }
        Ok(())
    }

    pub fn embed_text(&self, scope: &Path, closed: &AtomicBool) -> Result<()> {
        if !self.model.lock().unwrap().available() {
            return Ok(());
        }
        self.embed_range(scope_bounds(scope), closed, false)
    }

    fn embed_range(
        &self,
        (low, high): (String, String),
        closed: &AtomicBool,
        live: bool,
    ) -> Result<()> {
        let db = self.connect()?;
        let pending = if live {
            "FROM passages p LEFT JOIN rust_text_vectors v ON v.id=p.id
            WHERE p.body<>'' AND v.id IS NULL AND p.path=?1 AND ?2 IS NOT NULL"
        } else {
            "FROM passages p LEFT JOIN rust_text_vectors v ON v.id=p.id
            WHERE p.body<>'' AND v.id IS NULL AND (p.path COLLATE FIELDGLASS_PATH>=? AND p.path COLLATE FIELDGLASS_PATH<?)"
        };
        let total: i64 = db.query_row(
            &format!("SELECT count(*) {pending}"),
            params![low, high],
            |r| r.get(0),
        )?;
        if total == 0 {
            return Ok(());
        }
        // Materialize only identifiers once. Do not sort the whole library
        // again for every 32 passages or hold a read transaction during inference.
        let ids = db
            .prepare(&format!(
                "SELECT p.id {pending} ORDER BY length(p.body),p.id"
            ))?
            .query_map(params![low, high], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut body_by_id = db.prepare(&format!("SELECT p.body {pending} AND p.id=?3"))?;
        let mut completed = if live {
            0i64
        } else {
            db.query_row("SELECT count(*) FROM passages p JOIN rust_text_vectors v ON v.id=p.id
                WHERE p.body<>'' AND p.path COLLATE FIELDGLASS_PATH>=? AND p.path COLLATE FIELDGLASS_PATH<?",
                params![low,high], |r| r.get::<_,i64>(0))?
        };
        let total = total + completed;
        if !live {
            self.set_status(&format!("Indexed {completed} of {total} passages"))?;
        }
        let mut last_update = Instant::now();
        let before = completed;
        let mut failures = 0usize;
        for id in ids {
            if closed.load(Ordering::Relaxed) {
                break;
            }
            if !live {
                self.drain_changes(&db, closed, 4)?;
            }
            let Some(body) = body_by_id
                .query_row(params![low, high, id], |row| row.get::<_, String>(0))
                .optional()?
            else {
                continue;
            };
            let mut model = self.model.lock().unwrap();
            let vector = match model.document(&body) {
                Ok(v) => v,
                Err(err) => {
                    if model.startup_failed() {
                        return Err(err);
                    }
                    failures += 1;
                    crate::append_log(
                        &self.profile,
                        &format!("Embedding skipped for passage {id}: {err:#}"),
                    );
                    continue;
                }
            };
            drop(model);
            db.execute(
                    "INSERT OR REPLACE INTO rust_text_vectors SELECT id,? FROM passages WHERE id=? AND body=?",
                    params![encode(&vector), id,body],
                )?;
            completed += 1;
            if last_update.elapsed() >= Duration::from_secs(1) {
                if !live {
                    self.set_status(&format!("Indexed {completed} of {total} passages"))?;
                }
                last_update = Instant::now();
            }
        }
        if completed == before && failures != 0 && !closed.load(Ordering::Relaxed) {
            bail!("All {failures} attempted document embeddings failed");
        }
        Ok(())
    }

    pub fn search(&self, query: &str, scope: &Path) -> Result<Vec<Match>> {
        let db = self.connect()?;
        let (low, high) = scope_bounds(scope);
        let mut results = Vec::new();
        let mut added = HashSet::new();
        let exact = fts_query(query);
        if !exact.is_empty() {
            let mut rows = db.prepare("SELECT p.path,p.location FROM fts JOIN passages p ON p.id=fts.rowid WHERE fts MATCH ?1
                AND p.body<>'' AND (?2='' OR (p.path COLLATE FIELDGLASS_PATH>=?2 AND p.path COLLATE FIELDGLASS_PATH<?3))
                ORDER BY bm25(fts),p.path,p.id")?;
            for hit in rows.query_map(params![exact, low, high], |r| {
                Ok(Match {
                    path: r.get(0)?,
                    start_ms: None,
                    reason: "Text match".into(),
                    location: r.get(1)?,
                })
            })? {
                let hit = hit?;
                if added.insert(hit.path.clone()) {
                    results.push(hit);
                }
            }
        }
        // Include containing folders even for formats with no content decoder.
        let folded = query.to_lowercase();
        let words: Vec<_> = folded
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .take(24)
            .collect();
        if !words.is_empty() && !query.contains('"') {
            let mut paths = db.prepare("SELECT path FROM files WHERE ?1='' OR
                (path COLLATE FIELDGLASS_PATH>=?1 AND path COLLATE FIELDGLASS_PATH<?2) ORDER BY path")?;
            let mut rows = paths.query(params![low, high])?;
            let mut folders = Vec::new();
            while let Some(row) = rows.next()? {
                let path: String = row.get(0)?;
                let lower = path.to_lowercase();
                let matches = |text: &str| {
                    words.iter().all(|word| {
                        text.split(|c: char| !c.is_alphanumeric()).any(|token| {
                            token == *word || (word.len() >= 3 && token.starts_with(word))
                        })
                    })
                };
                if matches(&lower) && added.insert(path.clone()) {
                    let file = matches(lower.rsplit(['/', '\\']).next().unwrap_or_default());
                    let hit = Match {
                        path,
                        start_ms: None,
                        location: String::new(),
                        reason: if file {
                            "Filename match"
                        } else {
                            "Folder path match"
                        }
                        .into(),
                    };
                    if file {
                        results.push(hit);
                    } else {
                        folders.push(hit);
                    }
                }
            }
            results.extend(folders);
        }
        if !meaningful_query(query) {
            return Ok(results);
        }
        let pending = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM media_moments) OR EXISTS(SELECT 1 FROM rust_text_vectors)",
            [],
            |r| r.get::<_, bool>(0),
        )?;
        if !pending {
            return Ok(results);
        }
        // Preserve lexical results if the model is busy, cold or offline.
        let (send, recv) = std::sync::mpsc::channel();
        let model = self.model.clone();
        let text = query.to_owned();
        std::thread::Builder::new().spawn(move || {
            let until = Instant::now() + Duration::from_millis(350);
            loop {
                if let Ok(mut m) = model.try_lock() {
                    if m.available() {
                        let _ = send.send(m.query(&text));
                    }
                    break;
                }
                if Instant::now() >= until {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })?;
        let budget = if results.is_empty() { 15 } else { 3 };
        let Ok(Ok(needle)) = recv.recv_timeout(Duration::from_secs(budget)) else {
            return Ok(results);
        };
        let mut ranked: HashMap<String, (f32, Match)> = HashMap::new();
        {
            let mut q = db.prepare("SELECT m.path,m.kind,m.start_ms,m.end_ms,m.vector,m.location FROM media_moments m
                JOIN media_progress p ON p.path=m.path AND p.kind=m.kind
                WHERE p.version=?1 AND (?2='' OR (m.path COLLATE FIELDGLASS_PATH>=?2 AND m.path COLLATE FIELDGLASS_PATH<?3))")?;
            let mut rows = q.query(params![VERSION, low, high])?;
            while let Some(row) = rows.next()? {
                let bytes = row.get_ref(4)?.as_blob()?;
                let score = cosine(bytes, &needle);
                if score < MIN_MEDIA {
                    continue;
                }
                let (path, kind, start, end) = (
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    u64::try_from(row.get::<_, i64>(2)?)?,
                    u64::try_from(row.get::<_, i64>(3)?)?,
                );
                let (reason, location, start_ms) = if kind == "audio" {
                    (
                        "Audio match",
                        format!("{}–{}", content::clock(start), content::clock(end)),
                        Some(start),
                    )
                } else if kind == "video" {
                    ("Video frame match", content::clock(start), Some(start))
                } else {
                    ("Photo match", row.get(5)?, None)
                };
                add_hit(
                    &mut ranked,
                    score,
                    Match {
                        path,
                        location,
                        start_ms,
                        reason: reason.into(),
                    },
                );
            }
        }
        {
            let mut q = db.prepare("SELECT p.path,p.location,v.vector FROM rust_text_vectors v JOIN passages p ON p.id=v.id
                WHERE (?1='' OR (p.path COLLATE FIELDGLASS_PATH>=?1 AND p.path COLLATE FIELDGLASS_PATH<?2))")?;
            let mut rows = q.query(params![low, high])?;
            while let Some(row) = rows.next()? {
                let score = cosine(row.get_ref(2)?.as_blob()?, &needle);
                if score >= MIN_MEDIA {
                    add_hit(
                        &mut ranked,
                        score,
                        Match {
                            path: row.get(0)?,
                            location: row.get(1)?,
                            start_ms: None,
                            reason: "Related text".into(),
                        },
                    );
                }
            }
        }
        let mut ranked: Vec<_> = ranked.into_values().collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));
        // Suppress the weak tail of approximate matches relative to this query.
        // Direct path and full-text matches are never subject to this threshold.
        let floor = ranked.first().map(|top| top.0 - 0.06).unwrap_or(MIN_MEDIA);
        // Do not attach a weak approximate match to a strong literal result.
        let has_literal = !results.is_empty();
        let positions: HashMap<_, _> = results
            .iter()
            .enumerate()
            .map(|(i, hit)| (hit.path.clone(), i))
            .collect();
        for (score, hit) in ranked {
            if score < floor || (has_literal && hit.reason == "Related text" && score < 0.70) {
                continue;
            }
            if let Some(&index) = positions.get(&hit.path) {
                if hit.start_ms.is_some() || hit.reason == "Photo match" {
                    results[index] = hit;
                }
            } else {
                results.push(hit);
            }
        }
        Ok(results)
    }

    pub fn status(&self) -> Result<Status> {
        let db = self.connect()?;
        let mut statement = db.prepare(
            "SELECT r.path,count(f.path),count(CASE WHEN f.note<>'' THEN 1 END)
            FROM roots r LEFT JOIN files f ON r.path=f.root GROUP BY r.path ORDER BY r.path",
        )?;
        let mut folders = Vec::new();
        for row in
            statement.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))?
        {
            let (path, files, limited_files) = row?;
            let indexed_passages = db.query_row("SELECT count(*) FROM passages p JOIN files f ON f.path=p.path WHERE f.root=? AND p.body<>''", [&path], |r| r.get(0))?;
            let (photos, recording_moments) = db.query_row("SELECT coalesce(sum(m.kind='photo'),0),coalesce(sum(m.kind IN ('audio','video')),0)
                FROM media_moments m JOIN files f ON f.path=m.path WHERE f.root=?", [&path], |r| Ok((r.get(0)?,r.get(1)?)))?;
            let (last_complete_walk,directories_seen,eligible_files_seen,scan_issue,retry_at) =
                db.query_row("SELECT last_ok,directories,eligible,coalesce(issue,job_issue),
                CASE WHEN issue IS NOT NULL AND issue<>'Checking folders' THEN next_check ELSE nullif(retry,0) END
                FROM rust_coverage WHERE path=?", [&path], |row|
                Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)))
                .optional()?.unwrap_or_default();
            let live_updates = db
                .query_row(
                    "SELECT mode FROM watch_state WHERE root=? AND heartbeat>unixepoch()-90",
                    [&path],
                    |row| row.get(0),
                )
                .optional()?;
            let pending_changes = db.query_row(
                "SELECT count(*) FROM watch_queue WHERE root=?",
                [&path],
                |row| row.get(0),
            )?;
            folders.push(Source {
                live_updates,
                pending_changes,
                last_complete_walk,
                directories_seen,
                eligible_files_seen,
                scan_issue,
                retry_at,
                path,
                files,
                indexed_passages,
                photos,
                recording_moments,
                limited_files,
            });
        }
        let index_bytes = ["library.sqlite", "library.sqlite-wal", "library.sqlite-shm"]
            .iter()
            .filter_map(|name| fs::metadata(self.profile.join(name)).ok())
            .map(|m| m.len())
            .sum();
        let model_bytes = ["gemma2", "model"]
            .iter()
            .map(|name| {
                WalkDir::new(self.profile.join(name))
                    .into_iter()
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_type().is_file())
                    .filter_map(|entry| entry.metadata().ok())
                    .map(|m| m.len())
                    .sum::<u64>()
            })
            .sum();
        let last_job: String = db
            .query_row("SELECT status FROM rust_index_state WHERE id=1", [], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or_else(|| "No Rust index job recorded".into());
        let failed = folders.iter().filter(|f| f.retry_at.is_some()).count();
        let last_job = if failed > 0
            && !last_job.starts_with("Checking ")
            && !last_job.starts_with("Indexed ")
        {
            format!("Incomplete scan · {failed} queued for retry")
        } else {
            last_job
        };
        Ok(Status {
            folders,
            index_bytes,
            model_bytes,
            last_job,
        })
    }
}

// Identifiers, literal phrases and explicit filenames need exact search.
// Dense similarity on opaque codes produces unrelated nearest neighbours.
fn meaningful_query(query: &str) -> bool {
    if query.contains('"') {
        return false;
    }
    let q = query.trim();
    if !q.contains(char::is_whitespace) && declared_category(Path::new(q)).is_some() {
        return false;
    }
    q.split_whitespace().any(|word| {
        let letters = word.chars().filter(|ch| ch.is_alphabetic()).count();
        !word.contains(|ch: char| ch.is_ascii_digit())
            && (letters >= 3 || (letters >= 1 && !word.is_ascii()))
    })
}

fn fts_query(query: &str) -> String {
    query
        .split('"')
        .enumerate()
        .filter_map(|(i, part)| {
            let words: Vec<_> = part
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|s| !s.is_empty())
                .take(24)
                .collect();
            if words.is_empty() {
                return None;
            }
            if i % 2 == 1 {
                Some(format!("\"{}\"", words.join(" ")))
            } else {
                Some(
                    words
                        .iter()
                        .map(|word| format!("\"{word}\"*"))
                        .collect::<Vec<_>>()
                        .join(" AND "),
                )
            }
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn add_hit(best: &mut HashMap<String, (f32, Match)>, score: f32, hit: Match) {
    if best.get(&hit.path).is_none_or(|(previous, old)| {
        if (score - *previous).abs() < 0.015
            && hit.reason == old.reason
            && let (Some(new), Some(prior)) = (hit.start_ms, old.start_ms)
            && new.abs_diff(prior) <= 9_000
        {
            return new < prior;
        }
        score > *previous
    }) {
        best.insert(hit.path.clone(), (score, hit));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_model_start_keeps_durable_retry_and_lexical_match() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().join("profile");
        let model = profile.join("gemma2");
        fs::create_dir_all(model.join("runtime"))?;
        for name in [
            "embeddinggemma-2-Q8_0.gguf",
            "mmproj-embeddinggemma-2-Q8_0.gguf",
            "runtime/llama-server.exe",
        ] {
            fs::write(model.join(name), [])?;
        }
        let root = tmp.path().join("root");
        fs::create_dir(&root)?;
        fs::write(root.join("a.txt"), "rabbit")?;
        let index = Index::open(profile)?;
        let key = index.add_folder(&root)?;
        crate::process_job(&index, &key, &AtomicBool::new(false))?;
        assert!(index.connect()?.query_row("SELECT refresh=1 AND retry>unixepoch() AND job_issue IS NOT NULL FROM rust_coverage WHERE path=?", [&key],|r|r.get::<_,bool>(0))?);
        assert_eq!(index.search("rabbit", &root)?.len(), 1);
        Ok(())
    }

    #[test]
    fn scoped_scan_keeps_existing_passages() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("root");
        let nested = root.join("Bag Art");
        fs::create_dir_all(&nested)?;
        fs::write(nested.join("Rabbit.txt"), "content")?;
        let index = Index::open(tmp.path().join("profile"))?;
        let key = index.add_folder(&root)?;
        crate::process_job(&index, &key, &AtomicBool::new(false))?;
        let db = index.connect()?;
        db.execute("UPDATE passages SET body='kept' WHERE body='content'", [])?;
        let (_, scope) = index.scopes(&nested)?.pop().unwrap();
        assert_eq!(scope.file_name().unwrap(), "Bag Art");
        crate::run_job(&index, &nested, &AtomicBool::new(false))?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM passages WHERE body='kept'", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        Ok(())
    }

    #[test]
    fn completion_cannot_erase_new_audit_or_add() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("root");
        fs::create_dir(&root)?;
        let index = Index::open(tmp.path().join("profile"))?;
        let key = index.add_folder(&root)?;
        let token = index.request_version(&key)?;
        index.audit_root(&key)?;
        index.finish_request(&key, token)?;
        assert_eq!(
            index.next_requested_folder()?.as_deref(),
            Some(key.as_str())
        );
        let token = index.request_version(&key)?;
        index.add_folder(&root)?;
        index.finish_request(&key, token)?;
        assert_eq!(
            index.next_requested_folder()?.as_deref(),
            Some(key.as_str())
        );
        index.complete_request(&key)?;
        assert_eq!(index.next_requested_folder()?, None);
        Ok(())
    }

    #[test]
    fn mixed_case_name_and_historical_timestamp_survive_scan() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("library");
        fs::create_dir_all(&root)?;
        let file = root.join("My Report.TXT");
        fs::write(&file, "rabbit")?;
        fs::File::options()
            .write(true)
            .open(&file)?
            .set_modified(UNIX_EPOCH - Duration::from_secs(86400))?;
        let index = Index::open(tmp.path().join("profile"))?;
        let key = index.add_folder(&root)?;
        crate::process_job(&index, &key, &AtomicBool::new(false))?;
        let (path, stamp): (String, i64) =
            index
                .connect()?
                .query_row("SELECT path,mtime FROM files", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
        assert!(path.ends_with("My Report.TXT"));
        assert!(stamp < 0);
        Ok(())
    }

    #[test]
    fn migrate_legacy_without_rowid_moments_retains_vectors() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = Connection::open(tmp.path().join("library.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE media_moments(path TEXT NOT NULL,kind TEXT NOT NULL,
            start_ms INTEGER NOT NULL,end_ms INTEGER NOT NULL,vector BLOB NOT NULL,
            PRIMARY KEY(path,kind,start_ms)) WITHOUT ROWID;
            INSERT INTO media_moments VALUES('test','video',1,2,X'ABCD');",
        )?;
        drop(db);
        for _ in 0..2 {
            let index = Index::open(tmp.path().to_owned())?;
            let row: (String, String) = index.connect()?.query_row(
                "SELECT location,hex(vector) FROM media_moments WHERE start_ms=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!(row, (String::new(), "ABCD".to_owned()));
        }
        Ok(())
    }

    #[test]
    fn replace_and_cascade_keep_fts_consistent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("docs");
        fs::create_dir(&root)?;
        let index = Index::open(temp.path().join("db"))?;
        let key = index.add_folder(&root)?;
        let db = index.connect()?;
        let path = normalize(&root.join("words.txt"));
        db.execute(
            "INSERT INTO files VALUES (?1,?2,'Text',1,1,'')",
            params![path, key],
        )?;
        db.execute(
            "INSERT INTO passages(path,name,location,body) VALUES(?,'','','oldword')",
            [&path],
        )?;
        db.execute(
            "INSERT OR REPLACE INTO files VALUES (?1,?2,'Text',2,2,'')",
            params![path, key],
        )?;
        db.execute(
            "INSERT INTO passages(path,name,location,body) VALUES(?,'','','newword')",
            [&path],
        )?;
        db.execute("INSERT INTO fts(fts,rank) VALUES('integrity-check',1)", [])?;
        db.execute("DELETE FROM files WHERE root=?", [&key])?;
        db.execute("INSERT INTO fts(fts,rank) VALUES('integrity-check',1)", [])?;
        Ok(())
    }

    #[test]
    fn legacy_root_recovers_after_disconnect_without_losing_existing_entries() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().join("profile");
        let root = tmp.path().join("library");
        let nested = root.join("nested");
        fs::create_dir_all(&nested)?;
        fs::write(nested.join("poster.ai"), "")?;
        let index = Index::open(profile.clone())?;
        let key = index.add_folder(&root)?;
        index.complete_request(&key)?;
        assert_eq!(index.due_roots()?, vec![key.clone()]);
        index.audit_root(&key)?;
        assert_eq!(index.status()?.folders[0].directories_seen, 2);
        assert!(index.due_roots()?.is_empty());
        index.complete_request(&key)?;
        let offline = tmp.path().join("offline");
        fs::rename(&root, &offline)?;
        assert!(index.audit_root(&key).is_err());
        crate::process_job(&index, &key, &AtomicBool::new(false))?;
        let index = Index::open(profile)?;
        let status = index.status()?;
        assert_eq!(status.folders[0].files, 1);
        assert!(status.folders[0].retry_at.is_some());
        assert!(status.folders[0].scan_issue.is_some());
        assert!(index.next_requested_folder()?.is_none());
        fs::rename(&offline, &root)?;
        fs::write(nested.join("new.psd"), "")?;
        index
            .connect()?
            .execute("UPDATE rust_coverage SET next_check=0,retry=0", [])?;
        assert_eq!(
            index.next_requested_folder()?.as_deref(),
            Some(key.as_str())
        );
        index.audit_root(&key)?;
        crate::process_job(&index, &key, &AtomicBool::new(false))?;
        let status = index.status()?;
        assert_eq!(status.folders[0].files, 2);
        assert!(status.folders[0].scan_issue.is_none());
        assert!(index.next_requested_folder()?.is_none());
        index.remove_folder(&root)?;
        assert!(index.due_roots()?.is_empty());
        Ok(())
    }

    #[test]
    fn codes_and_filenames_do_not_generate_approximate_results() {
        for text in [
            "zzqxunmatched52876",
            "SH-1129",
            "123456",
            "a",
            "proof.pdf",
            r#""pine forest""#,
        ] {
            assert!(!meaningful_query(text), "{text}");
        }
        for text in [
            "bag art",
            "red bicycle",
            "invoice 345",
            "rabbit",
            "\u{5496}\u{5561}",
        ] {
            assert!(meaningful_query(text));
        }
    }

    #[test]
    fn interruption_keeps_queue_and_prevents_pruning() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("files");
        fs::create_dir(&root)?;
        let file = root.join("one.ai");
        fs::write(&file, "")?;
        let index = Index::open(tmp.path().join("profile"))?;
        let key = index.add_folder(&root)?;
        index.audit_root(&key)?;
        fs::remove_file(&file)?;
        let stop = AtomicBool::new(true);
        assert!(index.catalog(&key, &root, &stop).is_err());
        crate::process_job(&index, &key, &stop)?;
        assert_eq!(index.status()?.folders[0].files, 1);
        assert_eq!(index.next_requested_folder()?, Some(key.clone()));
        crate::process_job(&index, &key, &AtomicBool::new(false))?;
        assert_eq!(index.status()?.folders[0].files, 0);
        Ok(())
    }

    #[test]
    fn nested_discovery_and_batched_results() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("library");
        let nested = root.join("Bags").join("Artwork").join("layouts");
        fs::create_dir_all(&nested)?;
        let index = Index::open(tmp.path().join("profile"))?;
        let registered = index.add_folder(&root)?;
        for i in 0..131 {
            fs::write(nested.join(format!("print-{i}.psd")), "")?;
        }
        index
            .catalog(&registered, &root, &AtomicBool::new(false))?
            .1?;
        let matches = index.search("bag art", &root)?;
        assert_eq!(matches.len(), 131);
        let mut out = Vec::new();
        crate::write_matches(
            &mut out,
            crate::Response {
                matches,
                indexing: false,
            },
            true,
        )?;
        let pages: Vec<serde_json::Value> = std::str::from_utf8(&out)?
            .lines()
            .map(serde_json::from_str)
            .collect::<serde_json::Result<_>>()?;
        assert_eq!(pages.len(), 3);
        for (page, expected) in pages.iter().zip([64, 64, 3]) {
            assert_eq!(page["matches"].as_array().unwrap().len(), expected);
            assert_eq!(page["more"], expected == 64);
        }
        Ok(())
    }

    #[test]
    fn large_folder_search_includes_designs_and_respects_scope() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("Product Bags Art Files");
        fs::create_dir(&folder)?;
        for n in 0..205 {
            fs::write(folder.join(format!("layout-{n}.ai")), "")?;
        }
        let index = Index::open(temp.path().join("profile"))?;
        let root = index.add_folder(&folder)?;
        index.discover(&root, &folder)?;
        index.discover(&root, &folder)?;
        assert_eq!(index.search("bag art", &folder)?.len(), 205);
        index.catalog(&root, &folder, &AtomicBool::new(false))?.1?;
        assert_eq!(index.search("bag art", Path::new(""))?.len(), 205);
        assert_eq!(index.search("bag art", &folder)?.len(), 205);
        assert!(
            index
                .search("bag art", &temp.path().join("other"))?
                .is_empty()
        );
        assert!(index.search("bag cart", &folder)?.is_empty());
        assert_eq!(index.search("layout 22", &folder)?.len(), 1);
        Ok(())
    }

    #[test]
    fn scoped_search_requires_an_added_folder_and_removal_preserves_originals() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let first = temp.path().join("E Tags");
        let second = temp.path().join("E Tags Backup");
        fs::create_dir(&first)?;
        fs::create_dir(&second)?;
        fs::write(
            first.join("inspection.txt"),
            "Restart the boiler after inspecting the valve.",
        )?;
        fs::write(
            second.join("backups.txt"),
            "Restart the boiler after inspecting the valve.",
        )?;
        let index = Index::open(temp.path().join("profile"))?;
        assert!(!index.covers(&first)?);
        assert!(index.scopes(&first)?.is_empty());
        let cancelled = AtomicBool::new(false);
        for folder in [&first, &second] {
            let root = index.add_folder(folder)?;
            let (paths, check) = index.catalog(&root, folder, &cancelled)?;
            check?;
            assert_eq!(paths.len(), 1);
            index.index_file(&paths[0], &cancelled)?;
        }
        assert_eq!(index.search("inspecting valve", &first)?.len(), 1);
        assert_eq!(index.search("inspecting valve", Path::new(""))?.len(), 2);
        index.remove_folder(&first)?;
        assert!(!index.covers(&first)?);
        assert!(index.search("inspecting valve", &first)?.is_empty());
        assert!(first.join("inspection.txt").is_file());
        Ok(())
    }

    #[test]
    fn native_vectors_match_the_existing_index_encoding() {
        let mut vector = vec![0.0; DIMENSIONS];
        vector[21] = 1.0;
        assert_eq!(cosine(&encode(&vector), &vector), 1.0);
        assert_eq!(cosine(&[0, 0], &vector), 0.0);
    }
}
