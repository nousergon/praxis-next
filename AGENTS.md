# AGENTS.md

`CLAUDE.md` is a symlink to this file.

## This repository is public

Never commit or write in an issue: credentials or where they are kept; account ids, resource names, hostnames or instance ids; text from a private repository; prices, vendor terms or customers; personal data. Such facts belong in the operator's private configuration, and code reads them from there. CI scans for common shapes as a backstop.

## Working here

- Use a branch and a pull request. Run `make check` before pushing.
- `ARCHITECTURE.md` says what each module owns. Prefer deleting code to adding it.
- Use a dependency only when the standard library can't do the job.
- Keep a test only if it is the one that would catch a failure, and name it for that failure.
- Return errors instead of panicking. `unwrap`, `expect` and `panic!` are for tests only.
- Log a key step once, as one JSON line with the run id. Never log a secret or an outside service's raw error text.
