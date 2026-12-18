# Contributing to Fieldglass

Bug reports, fixes and small reproducible test cases are welcome. For a search problem, describe where you searched, the expected result and how to recreate it with synthetic files. Avoid posting private files, raw logs or search databases.

## Testing a change

1. Follow the [build guide](rustyfiles/README.md). Use a dedicated checkout at the pinned RustyFiles revision.
2. Run `cargo +1.100.1 test --locked --manifest-path backend/Cargo.toml`. For integration changes run the [relevant beta checks](BETA.md).
3. If you change the host, regenerate `rustyfiles/fieldglass.patch` from the pinned checkout. Include new files with `git add -N` before generating the diff. Confirm the patch applies to a clean upstream index with `./verify.ps1 -Checkout <clean-checkout>`.
4. In a pull request explain what changed, how to reproduce the original behavior and which checks passed. Mention any checks you could not run.

Keep generated binaries, models, indexes and personal settings out of commits. For network tests use a disposable share you control.
