#![cfg_attr(windows, windows_subsystem = "windows")]

mod content;
mod index;
mod model;

use anyhow::{Context, Result, bail};
use index::{Index, Match, normalize, valid_scope};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub(crate) fn hidden(executable: impl AsRef<OsStr>) -> Command {
    let command = Command::new(executable);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(0x08000000);
        command
    };
    command
}

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    directory: PathBuf,
    query: String,
    #[serde(default)]
    batches: bool,
}

#[derive(Default, Serialize)]
struct Response {
    matches: Vec<Match>,
    indexing: bool,
}

#[derive(Default)]
struct Jobs {
    pending: HashSet<String>,
    finished: HashMap<String, Instant>,
    active: Option<(String, Arc<AtomicBool>)>,
}

fn profile() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("FIELDGLASS_BETA_PROFILE") {
        return Ok(path.into());
    }
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is unavailable")?)
            .join("FieldglassBeta"),
    )
}

fn append_log(root: &Path, message: &str) {
    if let Ok(mut file) = OpenOptions::new()
        .append(true)
        .create(true)
        .open(root.join("provider-rust.log"))
    {
        let _ = writeln!(file, "{message}");
    }
}

fn run_job(index: &Index, directory: &Path, cancelled: &AtomicBool) -> Result<()> {
    let scopes = index.scopes(directory)?;
    if scopes.is_empty() {
        bail!(
            "Folder unavailable or no longer registered: {}",
            directory.display()
        );
    }
    for (root, scope) in scopes {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        index.set_status(&format!("Finding files in {}", scope.display()))?;
        let (paths, traversal) = index.catalog(&root, &scope, cancelled)?;
        let changes = index.connect()?;
        let mut errors = 0;
        let mut last_update = Instant::now();
        for (i, path) in paths.iter().enumerate() {
            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            if i == 0 || last_update.elapsed() >= Duration::from_secs(1) {
                index.drain_changes(&changes, cancelled, 4)?;
                index.set_status(&format!("Checking {} of {} files", i + 1, paths.len()))?;
                last_update = Instant::now();
            }
            if let Err(error) = index.index_file(path, cancelled) {
                errors += 1;
                if errors <= 4 {
                    append_log(
                        &index.profile,
                        &format!("Could not index a file: {error:#}"),
                    );
                }
            }
        }
        traversal?;
        if !cancelled.load(Ordering::Relaxed) {
            if let Err(error) = index.embed_text(&scope, cancelled) {
                append_log(
                    &index.profile,
                    &format!("Document embedding stopped: {error:#}"),
                );
                return Err(error);
            }
        }
        let message = if cancelled.load(Ordering::Relaxed) {
            "Indexing paused".into()
        } else if errors > 0 {
            format!("Checked {} files · {errors} indexing errors", paths.len())
        } else {
            format!("Checked {} files", paths.len())
        };
        index.set_status(&message)?;
        if cancelled.load(Ordering::Relaxed) {
            bail!("Indexing paused");
        }
        // A single bad decoder input must not replay an entire healthy share.
        // Individual failures remain visible in status and the local log.
    }
    Ok(())
}

fn queue(directory: &Path, jobs: &Mutex<Jobs>, sender: Option<&mpsc::SyncSender<String>>) -> bool {
    let Some(sender) = sender else { return false };
    if directory.as_os_str().is_empty() || !valid_scope(directory) {
        return false;
    }
    let scope = normalize(directory);
    let mut jobs = jobs.lock().unwrap();
    if jobs.pending.contains(&scope) || jobs.active.as_ref().is_some_and(|(path, _)| *path == scope)
    {
        return true;
    }
    if jobs
        .finished
        .get(&scope)
        .is_some_and(|until| *until > Instant::now())
    {
        return false;
    }
    if sender.try_send(scope.clone()).is_err() {
        return false;
    }
    if let Some((_, cancel)) = &jobs.active {
        cancel.store(true, Ordering::Relaxed);
    }
    jobs.pending.insert(scope);
    true
}

fn writer_lock(index: &Index) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(index.profile.join("rust-writer.lock"))?)
}

fn process_job(index: &Index, folder: &str, cancelled: &AtomicBool) -> Result<()> {
    let token = index.request_version(folder)?;
    match run_job(index, Path::new(folder), cancelled) {
        _ if cancelled.load(Ordering::Relaxed) => Ok(()),
        Ok(()) => index.finish_request(folder, token),
        Err(error) => {
            index.defer_request(folder, &format!("{error:#}"))?;
            append_log(
                &index.profile,
                &format!("Index incomplete for {folder}: {error:#}"),
            );
            index.set_status("Index incomplete")?;
            Ok(())
        }
    }
}

fn pending_folders(resume: Option<PathBuf>) -> Result<()> {
    let index = Index::open(profile()?)?;
    let lock = writer_lock(&index)?;
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    let marker = index.profile.join("stop-workers");
    std::thread::spawn(move || {
        loop {
            if marker.exists() {
                signal.store(true, Ordering::Relaxed);
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    if let Some(path) = resume {
        let root = normalize(&path);
        if !index.roots()?.contains(&root) {
            bail!("Only registered roots can be resumed");
        }
        lock.lock()?;
        index.embed_text(Path::new(&root), &stop)?;
    } else if lock.try_lock().is_err() {
        return Ok(());
    }
    while let Some(folder) = index.next_requested_folder()? {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        process_job(&index, &folder, &stop)?;
    }
    Ok(())
}

fn start_audit() {
    if let Ok(program) = std::env::current_exe() {
        let _ = hidden(program).arg("--audit").spawn();
    }
}

fn audit() -> Result<()> {
    let index = Index::open(profile()?)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(index.profile.join("coverage.lock"))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    for root in index.due_roots()? {
        if let Err(err) = index.audit_root(&root) {
            append_log(
                &index.profile,
                &format!("Incomplete folder check for {root}: {err:#}"),
            );
        }
    }
    if index.next_requested_folder()?.is_some() {
        hidden(std::env::current_exe()?)
            .arg("--index-pending")
            .spawn()?;
    }
    Ok(())
}

fn write_matches(output: &mut impl Write, mut response: Response, batches: bool) -> Result<()> {
    if !batches {
        // Older clients expect a single bounded line.
        response.matches.truncate(45);
        serde_json::to_writer(&mut *output, &response)?;
        writeln!(output)?;
        output.flush()?;
        return Ok(());
    }
    let mut rest = response.matches.as_slice();
    loop {
        let (page, next) = rest.split_at(rest.len().min(64));
        serde_json::to_writer(
            &mut *output,
            &serde_json::json!({
                "matches":page, "indexing":response.indexing, "more":!next.is_empty()
            }),
        )?;
        writeln!(output)?;
        output.flush()?;
        if next.is_empty() {
            return Ok(());
        }
        rest = next;
    }
}

fn serve(profile: PathBuf) -> Result<()> {
    let index = Index::open(profile)?;
    // Discovery has its own lock and lifetime so it can pass a large embedding backlog.
    let monitor = Arc::downgrade(&index);
    std::thread::spawn(move || {
        loop {
            let Some(owner) = monitor.upgrade() else {
                break;
            };
            if owner.due_roots().is_ok_and(|roots| !roots.is_empty()) {
                start_audit();
            }
            drop(owner);
            std::thread::sleep(Duration::from_secs(60));
        }
    });
    let lock = writer_lock(&index)?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let jobs = Arc::new(Mutex::new(Jobs::default()));
    let (sender, receiver) = mpsc::sync_channel::<String>(6);
    let job_thread = {
        let index = Arc::clone(&index);
        let jobs = Arc::clone(&jobs);
        let cancelled = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            let mut requested = None;
            while !cancelled.load(Ordering::Relaxed) {
                if requested.is_none() {
                    match receiver.recv_timeout(Duration::from_millis(500)) {
                        Ok(scope) => requested = Some(scope),
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                if lock.try_lock().is_err() {
                    std::thread::sleep(Duration::from_millis(300));
                    continue;
                }
                let Some(scope) = requested
                    .take()
                    .or_else(|| index.next_requested_folder().ok().flatten())
                else {
                    let _ = lock.unlock();
                    continue;
                };
                if cancelled.load(Ordering::Relaxed) {
                    break;
                }
                let stop_job = Arc::new(AtomicBool::new(false));
                jobs.lock().unwrap().active = Some((scope.clone(), Arc::clone(&stop_job)));
                if let Err(error) = process_job(&index, &scope, &stop_job) {
                    append_log(&index.profile, &format!("Index job stopped: {error:#}"));
                    std::thread::sleep(Duration::from_secs(2));
                }
                let _ = lock.unlock();
                let mut jobs = jobs.lock().unwrap();
                jobs.active = None;
                jobs.pending.remove(&scope);
                let cooldown = if stop_job.load(Ordering::Relaxed) {
                    12
                } else {
                    300
                };
                let now = Instant::now();
                jobs.finished
                    .insert(scope, now + Duration::from_secs(cooldown));
                jobs.finished.retain(|_, until| *until > now);
            }
        })
    };
    let input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    for line in input.lines() {
        let Ok(line) = line else { break };
        let mut batches = false;
        let response = if line.len() > 32_768 {
            Response::default()
        } else if let Ok(request) = serde_json::from_str::<Request>(&line) {
            batches = request.batches;
            if !request.directory.as_os_str().is_empty() && !valid_scope(&request.directory) {
                Response::default()
            } else {
                let query: String = request.query.trim().chars().take(1200).collect();
                if query.is_empty() {
                    Response::default()
                } else {
                    let indexing = index.covers(&request.directory).unwrap_or(false)
                        && queue(&request.directory, &jobs, Some(&sender));
                    let matches =
                        index
                            .search(&query, &request.directory)
                            .unwrap_or_else(|error| {
                                append_log(&index.profile, &format!("Search error: {error:#}"));
                                Vec::new()
                            });
                    Response { matches, indexing }
                }
            }
        } else {
            Response::default()
        };
        if write_matches(&mut output, response, batches).is_err() {
            break;
        }
    }
    cancelled.store(true, Ordering::Relaxed);
    if let Some((_, active)) = &jobs.lock().unwrap().active {
        active.store(true, Ordering::Relaxed);
    }
    drop(sender);
    let _ = job_thread.join();
    Ok(())
}

fn launch(mut arguments: impl Iterator<Item = std::ffi::OsString>) -> Result<()> {
    let program = arguments
        .next()
        .context("Supply the path to the patched rustyfiles.exe")?;
    let program = fs::canonicalize(program)?;
    let service = std::env::current_exe()?;
    start_audit();
    index::watch::start();
    let profile = profile()?;
    let instance = profile
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("fieldglass");
    Command::new(&program)
        .args(arguments)
        .env("RUSTYFILES_FIELDGLASS_PROVIDER", &service)
        .env("RUSTYFILES_NO_DOCK", "1")
        .env("RUSTYFILES_CONFIG_DIR", profile.join("rustyfiles"))
        .env_remove("RUSTYFILES_MULTI_INSTANCE")
        .env("RUSTYFILES_INSTANCE", format!("fieldglass-{instance}"))
        .env("RUSTYFILES_LOOK_INSTANCE", format!("fieldglass-{instance}"))
        .env("FIELDGLASS_BETA_PROFILE", &profile)
        .current_dir(
            program
                .parent()
                .context("RustyFiles executable has no directory")?,
        )
        .spawn()
        .context("Launching RustyFiles")?;
    Ok(())
}

fn main_result() -> Result<()> {
    if profile()?.join("stop-workers").exists() {
        bail!("Fieldglass is paused for removal");
    }
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(OsStr::to_str) {
        Some("--launch") => launch(args),
        Some("--status") => {
            let index = Index::open(profile()?)?;
            serde_json::to_writer_pretty(io::stdout().lock(), &index.status()?)?;
            Ok(())
        }
        Some("--catalog") => {
            let path = PathBuf::from(args.next().context("Supply a registered folder")?);
            let index = Index::open(profile()?)?;
            let scopes = index.scopes(&path)?;
            if scopes.is_empty() {
                bail!("No registered folder at this location");
            }
            for (root, scope) in scopes {
                index.discover(&root, &scope)?;
            }
            Ok(())
        }
        Some("--index") => {
            let path = PathBuf::from(args.next().context("Supply a folder to index")?);
            let index = Index::open(profile()?)?;
            if !index.covers(&path)? {
                index.add_folder(&path)?;
            }
            let lock = writer_lock(&index)?;
            lock.try_lock()
                .context("Another Fieldglass process is indexing")?;
            let token = index.request_version(&normalize(&path))?;
            run_job(&index, &path, &AtomicBool::new(false))?;
            index.finish_request(&normalize(&path), token)
        }
        Some("--add-folder") => {
            let path = PathBuf::from(args.next().context("Supply a folder to add")?);
            Index::open(profile()?)?.add_folder(&path)?;
            start_audit();
            index::watch::start();
            hidden(std::env::current_exe()?)
                .arg("--index-pending")
                .spawn()?;
            Ok(())
        }
        Some("--remove-folder") => {
            let path = PathBuf::from(args.next().context("Supply an indexed folder to remove")?);
            Index::open(profile()?)?.remove_folder(&path)
        }
        Some("--watch") => index::watch::run(Index::open(profile()?)?),
        Some("--audit") => audit(),
        Some("--index-pending") => pending_folders(None),
        Some("--resume-text") => pending_folders(Some(PathBuf::from(
            args.next().context("Supply a registered folder")?,
        ))),
        Some("--stdio") => serve(profile()?),
        _ => bail!("Use --stdio, --status, --index <folder>, or --launch <rustyfiles.exe>"),
    }
}

fn main() {
    if let Err(error) = main_result() {
        if let Ok(profile) = profile() {
            let _ = fs::create_dir_all(&profile);
            append_log(&profile, &format!("{error:#}"));
        }
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}
