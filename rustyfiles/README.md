# RustyFiles integration

Use Windows x64, PowerShell 7.2+, Git, rustup with the MSVC host, Visual Studio Build Tools (Desktop development with C++ and a Windows SDK), curl.exe, FFmpeg with ffprobe, and Poppler with pdftotext, pdftoppm and pdfimages on PATH. Install Tesseract with English data for OCR. Allow several GB for compilation. Use a short local path and an ordinary user account.

From the Fieldglass source root run `./install.ps1 -CheckOnly` to check prerequisites. Run `./install.ps1` to build and install. The script fetches [RustyFiles](https://github.com/gelenmedya/rustyfiles/tree/566067d971a7ee589d3fae86cdcf4a7529928d99) into a sibling folder named rustyfiles-fieldglass-beta, applies fieldglass.patch, uses Rust 1.100.1 with locked dependencies, builds the debug host and release provider, and runs the shellguard check. Use `-Checkout C:\src\rf-beta` for a different unused directory. Use a dedicated checkout without unrelated edits.

The model setup downloads pinned EmbeddingGemma 2 weights and a llama.cpp CPU runtime from Hugging Face and GitHub, checking download SHA-256 values. Review [model terms](https://huggingface.co/ggml-org/embeddinggemma-2-GGUF) and third-party licenses before distribution. These assets and decoders are separate from this package. Use `-SkipModel` for a build check without semantic search. Run `./backend/setup-model.ps1` later before adding folders.

The Start shortcut opens the patched application with its own configuration and the Dock disabled. To skip creating a shortcut use `-NoShortcut` and launch manually in PowerShell.

```powershell
$bin = Join-Path $env:LOCALAPPDATA 'FieldglassBeta\bin'
& "$bin\fieldglass.exe" --launch "$bin\rustyfiles.exe"
```

## Removal and updates

Exit the beta and DirectLook. Run `./uninstall.ps1 -WhatIf` to preview or `./uninstall.ps1` to remove binaries and the shortcut while keeping data. Run `./uninstall.ps1 -RemoveData` to delete the entire beta profile including the index, models and settings. Indexed source folders stay in place. If a worker is busy, let it finish or sign out and back in before retrying. Build directories and toolchains remain separate. For an update, uninstall keeping data, then install the new source from a fresh directory with a new checkout.

## Integrating by hand

Use a clean checkout of commit `566067d971a7ee589d3fae86cdcf4a7529928d99`. Run `git apply --check <absolute-path-to-fieldglass.patch>` followed by `git apply <absolute-path-to-fieldglass.patch>` there. See [build.ps1](build.ps1) for build targets and [PROTOCOL.md](PROTOCOL.md) for provider activation and responses. Keep the [upstream license](RustyFiles-LICENSE) with redistributed changes.
