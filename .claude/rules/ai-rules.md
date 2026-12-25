# Critical Rules

- `AI.md` is authoritative; `SPEC.md` overrides it only where explicitly stated.
- `IDEA.md` defines product scope and does not override implementation rules.
- Search and read the code, tests, and applicable specification before changes.
- Before the first edit, search the topic's terms, file names, numbers, and limits across the project and update every place that states it.
- Keep the product a single Rust binary with shared application logic.
- Build, test, lint, and execute binaries inside `casjaysdev/rust:latest`.
- Add tests for observable required behavior and run the project gates.
- Never commit secrets or claim a check that was not run.
- Use `gitcommit --dir /root/Projects/github/casapps/casterm all` to commit.
