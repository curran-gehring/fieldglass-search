# Local search provider

The RustyFiles patch is off unless `RUSTYFILES_FIELDGLASS_PROVIDER` points to an executable. The launcher sets it for the patched profile. RustyFiles starts the provider with `--stdio` on the first eligible search and keeps it for that browser process. The provider reads one UTF-8 JSON object per line and writes one reply per line.

```json
{"directory":"C:\\Recordings","query":"where someone talks about a pressure valve","batches":true}
```

```json
{"matches":[{"path":"C:\\Recordings\\maintenance.wav","start_ms":12000,"reason":"Audio match","location":"00:12–00:24"}],"indexing":false,"more":false}
```

An empty directory searches all selected folders. A nonempty directory scopes the results to paths below that folder. Set `batches` to true to receive all results in pages of up to 64 absolute paths. Read through the last line (`more` false or absent) before reading the next query's response, even if the query was cancelled. Empty results produce one final line. Clients that omit `batches` receive one legacy response with up to 45 matches. An untimed match uses `null` for `start_ms`. The `indexing` field indicates whether polling again may find newly indexed files. Closing the inherited pipe ends the worker.

Settings uses separate commands so it can read status while a search is running. `--status` prints JSON with `folders`, `index_bytes`, `model_bytes`, and `last_job`. Each folder includes its path, file count, indexed text passages, photos, and recording moments. `--add-folder <path>` registers and queues a source. `--remove-folder <path>` removes its index.

`--audit` checks registered folders due for discovery. The per-folder status fields `directories_seen` (including the root) and `eligible_files_seen` count entries in the most recent discovery attempt. `last_complete_walk` is the Unix timestamp in seconds of the last successful traversal or null. `scan_issue` describes a check in progress or a failure. `retry_at` is the earliest scheduled retry time in Unix seconds or null. These checks are separate from file decoding and vector generation. Keep status output and the local provider log private because errors can include file paths.

`--watch` runs a single background watcher per profile. The launcher and Add folder start it automatically. In `--status`, each folder reports `live_updates` (`Watching`, `Polling`, a retry message, or null if no recent heartbeat) and `pending_changes` (queued paths). Queued items are removed with their registered folder. Existing clients can ignore these fields.

The patch uses the public [RustyFiles source](https://github.com/gelenmedya/rustyfiles). The pinned revision and build steps are in the [integration README](README.md).

The beta defaults to `%LOCALAPPDATA%\FieldglassBeta`. For isolated provider tests use an empty directory in `FIELDGLASS_BETA_PROFILE`. Leave this variable unset for normal use. Office lock files beginning with `~$` are ignored. Repeated failures on an online root have a five-attempt retry limit. Check folder coverage and limited file counts separately from pending changes.
