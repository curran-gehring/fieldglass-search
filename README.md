# Fieldglass

Fieldglass adds local content search to RustyFiles. Describe a photo, a scene, a sound, or a passage. Open a recording result to start DirectLook at the matched moment.

- **Address bar.** Press Ctrl+L and type to search indexed drives and Fieldglass content in the current tab. Click an app suggestion to launch it. Enter keeps the results, and Escape cancels a live search. Use a path such as `C:\Projects`, `\\server\share` or `.\reports` to navigate.
- **Folder search and HyperSearch.** Ctrl+F filters the current folder. Press Enter to include subfolders. HyperSearch remains available separately.
- **Selected folders.** Use **Settings → Search → File search and index** to add or remove folders and see indexed content and disk usage under **Fieldglass Index**. Removing a folder clears its index entries. Original files stay in place.
- **Local runtime.** A Rust worker stores the index in SQLite and runs Google DeepMind’s [EmbeddingGemma 2](https://gemma.ai/models/embeddinggemma/model-card-v2/) through a local llama.cpp process.
- **Photos inside documents.** The index can identify embedded raster pictures in PDFs, Word documents, PowerPoint slides, and Excel sheets.
- **Folder and filename matches.** Unquoted terms can match across a path. For example, `bag art` finds files inside `Bags Artwork`. Formats such as Illustrator, Photoshop, and InDesign are searchable by name and location. Fieldglass does not extract their native design contents.

## Windows x64 installer

[Download the beta](https://github.com/curran-gehring/fieldglass-search/releases/tag/v0.3.0-beta.1) or see the [installation guide](installer/README.md). Setup is unsigned and requires internet access to download verified decoder packages. No Rust toolchain is required for the installer.

## Windows x64 developer beta · 0.3.0-beta.1

This independent search integration builds a patched copy of RustyFiles. Read the [build prerequisites](rustyfiles/README.md) and [beta test plan](BETA.md) first. From the extracted folder in PowerShell 7.2 or newer, run

```powershell
./install.ps1 -CheckOnly
./install.ps1
```

Open **RustyFiles with Fieldglass Beta** from Start. Choose a small folder in Settings before indexing a large library. The separate profile at `%LOCALAPPDATA%\FieldglassBeta` stores local paths, extracted content and vectors. Treat the index as sensitive. Installation needs internet access for source, dependencies, models and runtime. Fieldglass searches locally.

For another fork, apply [the patch](rustyfiles/fieldglass.patch) at RustyFiles commit `566067d971a7ee589d3fae86cdcf4a7529928d99`. Other clients can use the [provider protocol](rustyfiles/PROTOCOL.md).

## Indexing behavior

The Fieldglass launcher starts a background watcher for the selected local and network folders. It follows subfolders and tracks creations, edits, renames, moves and deletions. Repeated saves are grouped for about two seconds. A durable queue gives changed files priority between background indexing steps. Processing large recordings or waiting on a busy share can take longer.

The watcher continues after the window closes and exits when you remove the last folder. After a restart, opening RustyFiles through Fieldglass starts it again. It checks for missed changes on startup and reconnect, and compares file sizes and modification times every five minutes. When notifications are unavailable it falls back to one-minute checks. A server that silently drops notifications and preserves both size and modification time can hide an edit.

A separate check discovers missing file paths while extraction and embedding continue. It runs when a folder is added, when the launcher starts with a check due, and while the watcher or search provider is running. A successful check is due again after 24 hours. An incomplete check is due again after five minutes. The next launch picks up overdue work.

An inaccessible folder keeps its existing index entries until a complete scan can verify removals. Settings shows an incomplete scan warning when work is queued for retry. Run `fieldglass.exe --status | Out-Host` in PowerShell to see the affected folder and first error. A complete folder check means the scanner walked the accessible tree under its inclusion rules. Content extraction can still be in progress.

Discovery only catalogs supported file types. It skips Office lock files beginning with `~$`, links, Windows reparse points, the Fieldglass profile, and selected system, cache, dependency, and version-control directories. Cloud placeholders and linked folders may therefore need a local copy in a selected folder.

The progress bar tracks one step at a time. Fieldglass counts files after discovery, then counts the document passages that still need embeddings. The estimate appears after Settings observes at least five completed items over ten seconds. Long recordings and large documents can change the estimate considerably.

The index uses about 825 MiB of EmbeddingGemma 2 weights, plus the runtime and index. Video sampling uses three-second intervals. Audio uses overlapping twelve-second windows, and playback starts at the beginning of the matching window. A very brief visual event can fall between sampled frames.

Fieldglass can index common source and text files, Office documents, PDFs, image formats, and recordings. Picture search works on embedded raster images. Tesseract can supply English OCR for images and scanned PDFs. The source package uses separately installed native decoder tools.

Fieldglass is available under the [MIT license](LICENSE). The RustyFiles patch applies to the pinned MIT-licensed upstream checkout.

## Contributing

This is an independent, MIT-licensed source beta. See [Contributing](CONTRIBUTING.md) to report bugs, reproduce a search issue or submit a fix. Use synthetic examples and keep personal files and indexes private.
