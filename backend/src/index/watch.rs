//! Profile-local file notifications. Changes are journaled before expensive
//! decoding. Both the background writer and an idle watcher consume this queue.
use super::*;
use crate::{append_log, writer_lock};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{io, sync::mpsc, thread};

pub fn start() {
    if let Ok(exe) = std::env::current_exe() {
        if let Err(e) = crate::hidden(exe).arg("--watch").spawn() {
            if let Ok(p) = crate::profile() {
                append_log(&p, &format!("Cannot start watcher: {e}"));
            }
        }
    }
}

fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn allowed(root: &Path, path: &Path, profile: &Path) -> bool {
    let folded = normalize(path);
    let path = Path::new(&folded);
    valid_scope(path)
        && path != root
        && path.starts_with(root)
        && !path.starts_with(profile)
        && !path
            .parent()
            .unwrap_or(root)
            .strip_prefix(root)
            .unwrap_or(Path::new(""))
            .components()
            .any(|c| excluded_dir(&c.as_os_str().to_string_lossy()))
}

// Never descend through a junction supplied by a notification. A missing
// ancestor is handled as a deletion only if the registered root is reachable.
fn checked_meta(root: &Path, path: &Path) -> Result<Option<fs::Metadata>> {
    let mut current = root.to_path_buf();
    for part in path.strip_prefix(root)?.components() {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(m) if link(&m) => return Ok(None),
            Ok(m) if current == path => return Ok(Some(m)),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::read_dir(root)?;
                return Ok(None);
            }
            Err(err) => return Err(err.into()),
        }
    }
    bail!("Invalid watch path")
}

fn enqueue(db: &Connection, root: &str, path: &str, force: bool) -> Result<()> {
    if owner_file(Path::new(path)) {
        return Ok(());
    }
    db.execute(
        "INSERT INTO watch_queue(path,root,revision,due,force)
        SELECT ?1,path,1,unixepoch()+2,?3 FROM roots WHERE path=?2
        ON CONFLICT(path) DO UPDATE SET revision=revision+1,due=excluded.due,
        force=max(force,excluded.force),attempts=0",
        params![path, root, force],
    )?;
    Ok(())
}

impl Index {
    // Compare directory entries without opening file contents. A failed scan
    // never infers that the files in an unreadable subtree were removed.
    fn reconcile(&self, root: &str, scope: &Path, stop: &AtomicBool) -> Result<()> {
        let profile = PathBuf::from(normalize(&self.profile));
        let mut db = self.connect()?;
        let (low, high) = scope_bounds(scope);
        let mut known: HashMap<String, (i64, i64)> = {
            let mut q=db.prepare("SELECT path,mtime,size FROM files WHERE root=?1 AND path COLLATE FIELDGLASS_PATH>=?2 AND path COLLATE FIELDGLASS_PATH<?3")?;
            q.query_map(params![root, low, high], |r| {
                Ok((
                    normalize(Path::new(&r.get::<_, String>(0)?)),
                    (r.get(1)?, r.get(2)?),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        let mut todo = vec![scope.to_owned()];
        let mut changes = Vec::new();
        let mut failure = None;
        while let Some(dir) = todo.pop() {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let list = match fs::read_dir(&dir) {
                Ok(it) => it,
                Err(e) => {
                    failure = Some(e);
                    continue;
                }
            };
            for item in list {
                let (path, m) = match item.and_then(|f| Ok((f.path(), f.metadata()?))) {
                    Ok(pair) => pair,
                    Err(e) => {
                        failure = Some(e);
                        continue;
                    }
                };
                if link(&m) {
                    continue;
                }
                let key = normalize(&path);
                if Path::new(&key).starts_with(&profile) {
                    continue;
                }
                if m.is_dir() {
                    if !excluded_dir(&path.file_name().unwrap_or_default().to_string_lossy()) {
                        todo.push(path);
                    }
                } else if m.is_file() && declared_category(&path).is_some() {
                    if known.remove(&key) != Some((time_ns(&m)?, m.len() as i64)) {
                        changes.push(display_path(&path));
                    }
                }
            }
        }
        if failure.is_none() && scope.is_dir() {
            changes.extend(known.into_keys());
        }
        for batch in changes.chunks(128) {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let tx = db.transaction()?;
            for path in batch {
                enqueue(&tx, root, path, false)?;
            }
            tx.commit()?;
        }
        if let Some(e) = failure {
            return Err(e.into());
        }
        Ok(())
    }

    fn apply_change(&self, root: &str, path: &str, force: bool, closed: &AtomicBool) -> Result<()> {
        let p = Path::new(path);
        if owner_file(p) {
            return Ok(());
        }
        let r = Path::new(root);
        if !allowed(r, p, Path::new(&normalize(&self.profile))) {
            return Ok(());
        }
        let mut db = self.connect()?;
        let actual = r.join(
            p.components()
                .skip(r.components().count())
                .collect::<PathBuf>(),
        );
        let p = actual.as_path();
        let path = actual.to_str().unwrap();
        let meta = checked_meta(r, p)?;
        if meta.is_none() {
            let (low, high) = scope_bounds(p);
            db.execute(
                "DELETE FROM files WHERE root=?1 AND (path COLLATE FIELDGLASS_PATH=?2 OR
                (path COLLATE FIELDGLASS_PATH>=?3 AND path COLLATE FIELDGLASS_PATH<?4))",
                params![root, path, low, high],
            )?;
            return Ok(());
        }
        let meta = meta.unwrap();
        if meta.is_dir() {
            if !excluded_dir(&p.file_name().unwrap_or_default().to_string_lossy()) {
                self.reconcile(root, p, closed)?;
            }
            return Ok(());
        }
        let Some(kind) = declared_category(p) else {
            return Ok(());
        };
        if !meta.is_file() {
            return Ok(());
        }
        let mtime = time_ns(&meta)?;
        let size = meta.len() as i64;
        let prior:Option<(String,i64,i64)>=db.query_row("SELECT path,mtime,size FROM files WHERE path=?1 OR path COLLATE FIELDGLASS_PATH=?1 LIMIT 1",
            [path],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
        let mut stored = path.to_owned();
        if !force
            && let Some((old, t, n)) = &prior
            && old == path
            && (*t, *n) == (mtime, size)
        {
            stored = old.clone();
        } else {
            if kind != "Design" {
                fs::File::open(p)?;
            }
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if let Some((old, _, _)) = prior {
                tx.execute(
                    "DELETE FROM files WHERE path=? AND root=?",
                    params![old, root],
                )?;
            }
            let inserted = tx.execute(
                "INSERT INTO files SELECT ?1,path,?3,?4,?5,?6 FROM roots WHERE path=?2",
                params![
                    path,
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
            if inserted == 0 {
                return Ok(());
            }
            if kind != "Design" {
                tx.execute(
                    "INSERT INTO passages(path,name,location,body) VALUES(?,?,'','')",
                    params![path, p.file_stem().unwrap_or_default().to_string_lossy()],
                )?;
            }
            tx.commit()?;
        }
        if kind != "Design" {
            self.index_file(&stored, closed)?;
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM files WHERE path=? AND note='Text extraction failed')",
                [&stored],
                |row| row.get::<_, bool>(0),
            )? {
                bail!("Content is not readable yet");
            }
            if self.model.lock().unwrap().available() {
                self.embed_range((stored.clone(), format!("{stored}\u{1}")), closed, true)?;
            }
        }
        let after = fs::metadata(p)?;
        if time_ns(&after)? != mtime || after.len() as i64 != size {
            bail!("File changed during indexing");
        }
        Ok(())
    }

    pub(crate) fn drain_changes(
        &self,
        db: &Connection,
        closed: &AtomicBool,
        limit: usize,
    ) -> Result<()> {
        for _ in 0..limit {
            if closed.load(Ordering::Relaxed) {
                break;
            }
            let Some((root,path,revision,force,attempts))=db.query_row(
                "SELECT root,path,revision,force,attempts FROM watch_queue WHERE due<=unixepoch() ORDER BY due,rowid LIMIT 1",[],
                |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,bool>(3)?,r.get::<_,i64>(4)?))).optional()? else{break};
            let result = self.apply_change(&root, &path, force, closed);
            if closed.load(Ordering::Relaxed) {
                break;
            }
            if let Err(e) = result {
                // Avoid retry storms for corrupt files. Offline roots keep
                // their queued changes and the last good entries.
                if attempts >= 4 && Path::new(&root).is_dir() {
                    db.execute(
                        "DELETE FROM watch_queue WHERE path=? AND revision=?",
                        params![path, revision],
                    )?;
                    append_log(
                        &self.profile,
                        &format!("Change deferred to next scan: {path}: {e:#}"),
                    );
                    continue;
                }
                if attempts == 0 {
                    append_log(
                        &self.profile,
                        &format!("Retrying changed path {path}: {e:#}"),
                    );
                }
                db.execute("UPDATE watch_queue SET due=unixepoch()+min(900,5 << min(attempts,8)),attempts=attempts+1,force=0 WHERE path=? AND revision=?",params![path,revision])?;
            } else {
                db.execute(
                    "DELETE FROM watch_queue WHERE path=? AND revision=?",
                    params![path, revision],
                )?;
            }
        }
        Ok(())
    }
}

fn listener(
    root: &Path,
    tx: mpsc::SyncSender<Event>,
    overflow: Arc<AtomicBool>,
) -> notify::Result<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |msg: notify::Result<Event>| match msg {
        Ok(e) if !e.need_rescan() && !e.paths.is_empty() => {
            if !matches!(e.kind, EventKind::Access(_)) && tx.try_send(e).is_err() {
                overflow.store(true, Ordering::Relaxed);
            }
        }
        _ => overflow.store(true, Ordering::Relaxed),
    })?;
    watcher.watch(root, RecursiveMode::Recursive)?;
    Ok(watcher)
}

fn retry_reconnected_root(db: &Connection, root: &str) -> Result<bool> {
    // A reconnect supersedes the offline backoff, but only successful
    // discovery and indexing may clear their respective error messages.
    db.execute(
        "UPDATE watch_queue SET due=unixepoch(),attempts=0 WHERE root=? AND attempts>0",
        [root],
    )?;
    Ok(db.execute(
        "UPDATE rust_coverage SET next_check=0,retry=0 WHERE path=?
        AND (job_issue IS NOT NULL OR (issue IS NOT NULL AND issue<>'Checking folders'))",
        [root],
    )? > 0)
}

fn monitor(index: Arc<Index>, root: String, stop: Arc<AtomicBool>) -> Result<()> {
    let db = index.connect()?;
    let profile = PathBuf::from(normalize(&index.profile));
    let path = Path::new(&root);
    let (tx, rx) = mpsc::sync_channel(4096);
    let overflow = Arc::new(AtomicBool::new(false));
    let mut watcher = None;
    let mut refresh = Instant::now();
    let mut compare = Instant::now();
    let mut heartbeat = Instant::now();
    let mut comparison: Option<thread::JoinHandle<Result<()>>> = None;
    let mut online = false;
    let mut failed = false;
    let mut batch = HashMap::<String, bool>::new();
    let mut flush = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if overflow.swap(false, Ordering::Relaxed) {
            refresh = now;
            compare = now;
        }
        if now >= refresh {
            // Reopen even apparently healthy handles: SMB can silently drop
            // change subscriptions after a server reconnect.
            let next = listener(path, tx.clone(), overflow.clone());
            watcher = next.ok();
            refresh = now + Duration::from_secs(if watcher.is_some() { 600 } else { 30 });
            heartbeat = now;
        }
        if now >= heartbeat {
            let available = path.is_dir();
            if available && !online {
                compare = now;
                if retry_reconnected_root(&db, &root)? {
                    crate::start_audit();
                }
            }
            if !available {
                watcher = None;
                refresh = now + Duration::from_secs(10);
            }
            online = available;
            let mode = if !online {
                "Offline - retrying"
            } else if failed {
                "Incomplete - retrying"
            } else if watcher.is_some() {
                "Watching"
            } else {
                "Polling"
            };
            db.execute(
                "INSERT INTO watch_state SELECT path,?2,unixepoch() FROM roots WHERE path=?1
                ON CONFLICT(root) DO UPDATE SET mode=excluded.mode,heartbeat=excluded.heartbeat",
                params![root, mode],
            )?;
            heartbeat = now + Duration::from_secs(15);
        }
        if comparison.as_ref().is_some_and(|j| j.is_finished()) {
            let result = comparison.take().unwrap().join();
            failed = !matches!(result, Ok(Ok(())));
            if failed {
                compare = now + Duration::from_secs(60);
            }
            heartbeat = now;
        }
        if online && comparison.is_none() && now >= compare {
            let (index, dir, stop) = (index.clone(), root.clone(), stop.clone());
            comparison = Some(thread::spawn(move || {
                index.reconcile(&dir, Path::new(&dir), &stop)
            }));
            compare = now + Duration::from_secs(if watcher.is_none() { 60 } else { 300 });
        }
        if let Ok(event) = rx.recv_timeout(Duration::from_millis(200)) {
            let write = matches!(
                event.kind,
                EventKind::Modify(
                    notify::event::ModifyKind::Data(_) | notify::event::ModifyKind::Any
                )
            );
            for p in event.paths {
                let key = display_path(&p);
                let file = Path::new(&key);
                if !allowed(path, file, &profile) {
                    continue;
                }
                if write && declared_category(file).is_none() {
                    continue;
                }
                batch
                    .entry(key)
                    .and_modify(|v| *v |= write)
                    .or_insert(write);
            }
        }
        if !batch.is_empty()
            && (flush.elapsed() >= Duration::from_millis(300) || batch.len() >= 512)
        {
            let tx = db.unchecked_transaction()?;
            for (key, force) in batch.drain() {
                enqueue(&tx, &root, &key, force)?;
            }
            tx.commit()?;
            flush = Instant::now();
        }
    }
    Ok(())
}

pub fn run(index: Arc<Index>) -> Result<()> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(index.profile.join("watch.lock"))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    let db = index.connect()?;
    let writer = writer_lock(&index)?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let signal = Arc::downgrade(&shutdown);
    let marker = index.profile.join("stop-workers");
    thread::spawn(move || {
        while let Some(flag) = signal.upgrade() {
            if marker.exists() {
                flag.store(true, Ordering::Relaxed);
                break;
            }
            drop(flag);
            thread::sleep(Duration::from_millis(250));
        }
    });
    let mut monitors = HashMap::<String, (Arc<AtomicBool>, thread::JoinHandle<()>)>::new();
    let mut check = Instant::now();
    let mut audit = Instant::now();
    let mut release_model = None;
    loop {
        if shutdown.load(Ordering::Relaxed) || index.profile.join("stop-workers").exists() {
            return Ok(());
        }
        if Instant::now() >= check {
            let roots = match index.roots() {
                Ok(v) => v,
                Err(e) => {
                    append_log(&index.profile, &format!("Retrying watch roots: {e:#}"));
                    thread::sleep(Duration::from_secs(5));
                    continue;
                }
            };
            monitors.retain(|root, (stop, job)| {
                if !roots.contains(root) || job.is_finished() {
                    stop.store(true, Ordering::Relaxed);
                    false
                } else {
                    true
                }
            });
            if roots.is_empty() {
                return Ok(());
            }
            for root in roots {
                monitors.entry(root.clone()).or_insert_with(|| {
                    let index = index.clone();
                    let stop = Arc::new(AtomicBool::new(false));
                    let end = stop.clone();
                    (
                        stop,
                        thread::spawn(move || {
                            if let Err(e) = monitor(index.clone(), root, end) {
                                append_log(&index.profile, &format!("Watch restart: {e:#}"));
                            }
                        }),
                    )
                });
            }
            check = Instant::now() + Duration::from_secs(4);
        }
        if release_model.is_some_and(|at| Instant::now() >= at) {
            // Only this process uses the watcher's session. Keep it warm
            // during a burst, then release its child and sample cache.
            *index.model.lock().unwrap() = Model::new(index.profile.join("gemma2"));
            release_model = None;
        }
        if Instant::now() >= audit {
            if index.due_roots().is_ok_and(|v| !v.is_empty())
                || index.next_requested_folder().is_ok_and(|v| v.is_some())
            {
                crate::start_audit();
            }
            audit = Instant::now() + Duration::from_secs(60);
        }
        if db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM watch_queue WHERE due<=unixepoch())",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
            && writer.try_lock().is_ok()
        {
            let result = index.drain_changes(&db, &shutdown, 16);
            release_model = Some(Instant::now() + Duration::from_secs(60));
            writer.unlock()?;
            if let Err(e) = result {
                append_log(&index.profile, &format!("Change processing: {e:#}"));
            }
        }
        thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flush(index: &Index) -> Result<()> {
        let db = index.connect()?;
        db.execute("UPDATE watch_queue SET due=0", [])?;
        index.drain_changes(&db, &AtomicBool::new(false), 20)
    }

    #[test]
    fn reconnect_resumes_deferred_work_before_clearing_errors() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let folder = tmp.path().join("share");
        fs::create_dir(&folder)?;
        let index = Index::open(tmp.path().join("profile"))?;
        let root = index.add_folder(&folder)?;
        index.audit_root(&root)?;
        let db = index.connect()?;
        db.execute(
            "UPDATE rust_coverage SET refresh=1, retry=unixepoch()+300, job_issue='offline'",
            [],
        )?;
        assert!(index.next_requested_folder()?.is_none());
        assert!(retry_reconnected_root(&db, &root)?);
        assert_eq!(index.next_requested_folder()?, Some(root.clone()));
        assert_eq!(
            index.status()?.folders[0].scan_issue.as_deref(),
            Some("offline")
        );
        index.complete_request(&root)?;
        assert!(!retry_reconnected_root(&db, &root)?);
        Ok(())
    }

    #[test]
    fn owner_files_ignored_and_bad_changes_stop_retrying() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let folder = tmp.path().join("library");
        fs::create_dir(&folder)?;
        let index = Index::open(tmp.path().join("profile"))?;
        let key = index.add_folder(&folder)?;
        let db = index.connect()?;
        for name in ["~$book.xlsx", "~$letter.docx", "~$deck.pptx"] {
            let file = folder.join(name);
            fs::write(&file, "owner data")?;
            enqueue(&db, &key, &normalize(&file), true)?;
        }
        index.audit_root(&key)?;
        assert_eq!(index.status()?.folders[0].files, 0);
        assert_eq!(index.status()?.folders[0].pending_changes, 0);
        let file = folder.join("bad.docx");
        fs::write(&file, "not an Office archive")?;
        enqueue(&db, &key, &normalize(&file), true)?;
        for _ in 0..5 {
            flush(&index)?;
        }
        assert_eq!(index.status()?.folders[0].pending_changes, 0);
        assert_eq!(index.status()?.folders[0].limited_files, 1);
        Ok(())
    }

    #[test]
    fn missed_changes_survive_restart_and_offline_scan() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().join("profile");
        let folder = tmp.path().join("share");
        fs::create_dir_all(folder.join("nested"))?;
        let index = Index::open(profile.clone())?;
        let root = index.add_folder(&folder)?;
        let run = AtomicBool::new(false);
        let file = folder.join("nested").join("example.txt");
        fs::write(&file, "A frosted window")?;
        index.reconcile(&root, &folder, &run)?;
        drop(index);
        let index = Index::open(profile)?;
        flush(&index)?;
        assert_eq!(index.search("frosted", &folder)?.len(), 1);
        fs::write(&file, "fresh pine trees outside")?;
        index.reconcile(&root, &folder, &run)?;
        flush(&index)?;
        assert!(index.search("frosted", &folder)?.is_empty());
        assert_eq!(index.search("pine", &folder)?.len(), 1);
        let away = tmp.path().join("unavailable");
        fs::rename(&folder, &away)?;
        assert!(index.reconcile(&root, &folder, &run).is_err());
        enqueue(&index.connect()?, &root, &normalize(&file), false)?;
        flush(&index)?;
        assert_eq!(index.search("pine", &folder)?.len(), 1);
        assert_eq!(index.status()?.folders[0].pending_changes, 1);
        fs::rename(away, &folder)?;
        fs::remove_file(file)?;
        index.reconcile(&root, &folder, &run)?;
        flush(&index)?;
        assert!(index.search("pine", &folder)?.is_empty());
        Ok(())
    }

    #[test]
    fn changed_paths_are_scoped_and_removed_with_root() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("root");
        fs::create_dir(&root)?;
        let index = Index::open(root.join("profile"))?;
        let key = index.add_folder(&root)?;
        let db = index.connect()?;
        let path = root.join("active.txt");
        let normalized = normalize(&path);
        for dir in [
            root.join(".git"),
            root.join("profile"),
            tmp.path().join("other"),
        ] {
            fs::create_dir_all(&dir)?;
            let excluded = dir.join("hidden.txt");
            fs::write(&excluded, "blackbird")?;
            index.apply_change(&key, &normalize(&excluded), true, &AtomicBool::new(false))?;
        }
        assert_eq!(index.status()?.folders[0].files, 0);
        enqueue(&db, &key, &normalized, true)?;
        enqueue(&db, &key, &normalized, false)?;
        assert_eq!(
            db.query_row("SELECT revision FROM watch_queue WHERE force=1", [], |r| {
                r.get::<_, i64>(0)
            })?,
            2
        );
        index.remove_folder(&root)?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM watch_queue", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    }
}
