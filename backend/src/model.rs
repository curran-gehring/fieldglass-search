use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{self, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use crate::hidden;

pub const DIMENSIONS: usize = 512;
const MODEL: &str = "embeddinggemma-2-Q8_0.gguf";
const PROJECTION: &str = "mmproj-embeddinggemma-2-Q8_0.gguf";

pub struct Model {
    dir: PathBuf,
    session: Option<Session>,
    retry: Option<Instant>,
    samples: HashMap<[u8; 32], Vec<f32>>,
    order: VecDeque<[u8; 32]>,
}

// The host may terminate the provider without running Rust destructors.
// A non-inherited job handle ties the local runtime to the owning process.
#[cfg(windows)]
pub(crate) fn runtime_job(child: &Child) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    // SAFETY: fresh job, owned exactly once. The information buffer is live
    // throughout the call and both handles remain valid during assignment.
    unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            std::ptr::addr_of!(info).cast(),
            std::mem::size_of_val(&info) as u32,
        ) == 0
            || AssignProcessToJobObject(handle, child.as_raw_handle()) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}

struct Session {
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
    child: Child,
    url: String,
    key: String,
    http: ureq::Agent,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Deserialize)]
struct ResultBody {
    data: Vec<Embedding>,
}

#[derive(Deserialize)]
struct Embedding {
    embedding: Vec<f32>,
}

impl Model {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            session: None,
            retry: None,
            samples: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn startup_failed(&self) -> bool {
        self.retry.is_some()
    }

    pub fn available(&self) -> bool {
        [MODEL, PROJECTION, "runtime/llama-server.exe"]
            .iter()
            .all(|file| self.dir.join(file).is_file())
    }

    pub fn query(&mut self, query: &str) -> Result<Vec<f32>> {
        self.embed(json!(format!("task: search result | query: {query}")))
    }

    pub fn document(&mut self, text: &str) -> Result<Vec<f32>> {
        self.embed(json!(format!("title: none | text: {text}")))
    }

    pub fn media(&mut self, kind: &str, bytes: &[u8]) -> Result<Vec<f32>> {
        let mut digest = Sha256::new();
        digest.update([u8::from(kind == "audio")]);
        digest.update(bytes);
        let fingerprint = digest.finalize().into();
        if let Some(vector) = self.samples.get(&fingerprint) {
            return Ok(vector.clone());
        }
        let payload = STANDARD.encode(bytes);
        let part = if kind == "audio" {
            json!({"type":"input_audio","input_audio":{"data":payload,"format":"wav"}})
        } else {
            json!({"type":"image_url","image_url":{"url":format!("data:image/jpeg;base64,{payload}")}})
        };
        let vector = self.embed(json!([{"content":[part]}]))?;
        self.samples.insert(fingerprint, vector.clone());
        self.order.push_back(fingerprint);
        if self.order.len() > 128
            && let Some(old) = self.order.pop_front()
        {
            self.samples.remove(&old);
        }
        Ok(vector)
    }

    fn embed(&mut self, input: Value) -> Result<Vec<f32>> {
        let restart = match &mut self.session {
            Some(session) => session.child.try_wait()?.is_some(),
            None => true,
        };
        if restart {
            self.session = None;
            if self.retry.is_some_and(|at| Instant::now() < at) {
                anyhow::bail!("Runtime startup cooling down");
            }
            self.session =
                Some(Session::start(&self.dir).inspect_err(|_| {
                    self.retry = Some(Instant::now() + Duration::from_secs(60))
                })?);
            self.retry = None;
        }
        let session = self.session.as_ref().expect("model started");
        let data = serde_json::to_vec(&json!({ "input": input }))?;
        let mut response = session
            .http
            .post(format!("{}/v1/embeddings", session.url))
            .header("Authorization", format!("Bearer {}", session.key))
            .header("Content-Type", "application/json")
            .send(data.as_slice())?;
        let body = response
            .body_mut()
            .with_config()
            .limit(1024 * 1024)
            .read_to_vec()?;
        let mut body: ResultBody = serde_json::from_slice(&body)?;
        let vector = body
            .data
            .pop()
            .context("EmbeddingGemma returned no vector")?
            .embedding;
        if vector.len() != 768 {
            bail!("Unexpected EmbeddingGemma output size");
        }
        let shortened = &vector[..DIMENSIONS];
        let norm = shortened.iter().map(|v| v * v).sum::<f32>().sqrt();
        if !norm.is_finite() || norm == 0.0 {
            bail!("Invalid EmbeddingGemma embedding");
        }
        Ok(shortened.iter().map(|v| v / norm).collect())
    }
}

impl Session {
    fn start(dir: &Path) -> Result<Self> {
        let reserved = TcpListener::bind(("127.0.0.1", 0))?;
        let port = reserved.local_addr()?.port().to_string();
        drop(reserved);
        // The child validates the key; pipe callers are the only interface exposed by Fieldglass.
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!("OS random generator: {e}"))?;
        let key = STANDARD.encode(random).replace(['+', '/', '='], "");
        let log = File::create(dir.join("rust-runtime.log"))?;
        let runtime = dir.join("runtime");
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get().min(6))
            .to_string();
        let mut child = hidden(runtime.join("llama-server.exe"))
            .current_dir(runtime)
            .args([
                "--host",
                "127.0.0.1",
                "--port",
                &port,
                "--api-key",
                &key,
                "--offline",
                "--no-webui",
                "--no-webui-mcp-proxy",
                "--embedding",
                "--parallel",
                "1",
                "--ctx-size",
                "2048",
                "--batch-size",
                "2048",
                "--ubatch-size",
                "2048",
                "--threads",
                &threads,
                "--n-gpu-layers",
                "0",
                "--no-mmproj-offload",
                "--image-max-tokens",
                "128",
            ])
            .arg("--model")
            .arg(dir.join(MODEL))
            .arg("--mmproj")
            .arg(dir.join(PROJECTION))
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .context("Starting the local EmbeddingGemma runtime")?;
        #[cfg(windows)]
        let job = runtime_job(&child)
            .map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                error
            })
            .context("Attaching the model runtime to Fieldglass")?;
        let http: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .timeout_connect(Some(Duration::from_secs(2)))
            .timeout_global(Some(Duration::from_secs(90)))
            .build()
            .into();
        let mut session = Self {
            #[cfg(windows)]
            _job: job,
            child,
            url: format!("http://127.0.0.1:{port}"),
            key,
            http,
        };
        let deadline = Instant::now() + Duration::from_secs(45);
        while Instant::now() < deadline && session.child.try_wait()?.is_none() {
            if session
                .http
                .get(format!("{}/health", session.url))
                .call()
                .is_ok()
            {
                return Ok(session);
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        bail!("EmbeddingGemma did not start; see rust-runtime.log");
    }
}
