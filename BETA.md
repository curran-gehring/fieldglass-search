# Fieldglass 0.3.0-beta.1

See the [offline installer guide](installer/README.md) for the private evaluation package and test scripts.

This Windows x64 source preview is for developers testing a pinned RustyFiles integration. It does not include prebuilt binaries, model weights, an index, credentials or a signed installer. The app uses a debug host and an optimized provider. Search results depend on extraction coverage, sampling and ranking. Exact file names and codes avoid approximate expansion. Unreadable files may remain searchable only by path.

## Repeatable checks

1. Follow [the integration guide](rustyfiles/README.md). With Rust 1.100.1 available, run `./verify.ps1 -Checkout C:\src\clean-rustyfiles` against a checkout at the documented revision with no staged edits. This checks patch applicability and runs the provider tests.
2. In the patched checkout run `cargo +1.100.1 test --locked -p rf-app --lib -- address_scope_and_navigation results_must_be_inside_the_active_folder`. Confirm both tests run.
3. Launch from Start. Add a disposable folder with nested files. Try a path, a multiword global search, Ctrl+F in a subfolder, and HyperSearch. Verify the file and location. Try a known recording and check DirectLook starts at the matched moment.
4. Try a photo and a document containing it. Check Settings during discovery and embedding. Create, overwrite, move, rename and delete files while indexing. Allow time for extraction. Restart during a scan and verify coverage catches up.
5. Repeat with a disposable network share. Disconnect and reconnect during a scan. Check that missing connectivity does not erase indexed results and missed changes are reconciled. A disconnected share can retain stale content locally. Remove the folder from the index to clear its entries.
6. Check removal with and without retaining the beta profile. Confirm the source files survive. Repeat on a fresh Windows account before wider rollout.

For reports include the beta revision, OS, file type, local or network storage, expected behavior and anonymized reproduction steps. Remove personal paths, queries, file contents and server names from logs.

## Small text retrieval comparison

[retrieval.json](retrieval.json) includes 20 synthetic passages and 12 queries with one zero-based expected document index per query. Rank by cosine similarity using 512 dimensions. Use the query and document prompts for each model. The test used llama.cpp b13435 on CPU with four threads and Q8_0 weights.

| Model | Top 1 | Top 3 | Embed 20 passages | Median query |
| --- | ---: | ---: | ---: | ---: |
| EmbeddingGemma 2 | 10/12 | 12/12 | 4.02 s | 107 ms |
| Voyage 4 Nano | 10/12 | 12/12 | 2.30 s | 117 ms |

These are single-run observations on a busy development PC. The test covers text similarity alone. It does not measure hybrid file search, media accuracy or sustained throughput. The beta uses only EmbeddingGemma 2.
