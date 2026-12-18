# Windows x64 standalone test build

Download the Windows x64 setup executable from [GitHub Releases](https://github.com/curran-gehring/fieldglass-search/releases). Run it under a normal Windows account. This unsigned beta includes RustyFiles, DirectLook, the Rust provider, EmbeddingGemma 2 and llama.cpp. Setup downloads approximately 274 MiB of versioned packages from GitHub for FFmpeg, Poppler, Tesseract and temporary 7-Zip tools. It verifies each SHA-256 before use. Allow 4 GiB of free space during setup. No developer tools are needed. Search and indexing work locally after installation.

Start **RustyFiles with Fieldglass Beta** and add a small folder in **Settings → Search → File search and index**. Run only one beta installation per account. If the source beta is installed, first use its uninstall script and move its retained profile aside. The standalone installer refuses to overwrite a source installation.

Choose **Quit** from the RustyFiles Beta tray icon to exit the background app, close DirectLook and use **Installed apps → Fieldglass Beta → Uninstall**. This removes the program, shortcut, shipped models and decoders. The index, runtime logs and settings can remain under `%LOCALAPPDATA%\FieldglassBeta`. Remove indexed folders in Settings first if you want their contents cleared. No source files need to be removed.

## Building the test package

Use a dedicated build directory, the exact RustyFiles revision and patch described in [the source guide](../rustyfiles/README.md), Rust 1.100.1 MSVC, Inno Setup 6.7.3 and trusted x64 tool distributions. Build from a short path without spaces. Use a clean, newly created staging directory. Never pass a live profile as the stage.

1. In the patched host checkout build the fast profile with static CRT and remapped build paths. Use `cargo +1.100.1 build --profile fast --locked -p rf-app -p rf-shellguard --bins`. For the evaluation build set `CARGO_PROFILE_FAST_OPT_LEVEL=1` and `CARGO_PROFILE_FAST_INCREMENTAL=false`.
2. Use `cargo +1.100.1 build --locked --release --manifest-path backend/Cargo.toml` for the provider. Set `RUSTFLAGS` for both builds to include `-C target-feature=+crt-static`, `--remap-path-prefix` for home and work directories and `-C link-arg=/PDBALTPATH:%_PDB%`.
3. Run `./installer/stage.ps1 -Stage <fresh-directory> -Crt <x64-redistributable-CRT-directory>` in a separate PowerShell session. Model downloads are verified by the source setup script. Optional `-ModelCache` reuses only the two hash-checked GGUF files. The staging script retrieves English OCR data. The installer retrieves the decoders at install time. Inspect the exact versions, dependencies and provenance of the binaries used.
4. Run `./installer/package.ps1 -Stage <stage> -HostBuild <fast-directory> -Provider <fieldglass.exe> -Output <output-directory>`. Keep the SHA-256 file with the resulting setup program.
5. Run `./installer/smoke.ps1 -Setup <absolute-setup-path>` in a dedicated test process with a fresh profile. It installs, tests, opens and closes the beta, then removes it. It leaves the test files and logs for review. Run `./installer/test-disconnect.ps1 -Provider <fieldglass.exe>` in a separate PowerShell process for the loopback SMB test. This requires an existing local Users share and unused Y drive. It only disconnects the temporary test mapping. It leaves disposable fixtures and an isolated test index for inspection.

The beta was tested with an isolated app profile on Windows 11. A pristine Windows VM test and code signing are still pending. The private staging directory and its binaries do not belong in the source repository.
