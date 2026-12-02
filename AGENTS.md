# lanectl — pointers for coding agents

- What the project is and promises, and the crate layout: [README.md](README.md)
- Disclosure policy — read before anything ships:
  [PUBLIC_DEVELOPMENT.md](PUBLIC_DEVELOPMENT.md)
- Issue, branch, commit and PR conventions:
  [CONTRIBUTING.md](CONTRIBUTING.md)
- Security reports: [SECURITY.md](SECURITY.md)
- Documentation lives in RustDoc only (`cargo doc`), with no `docs/`
  directory: concepts, design, flow diagrams, configuration and file formats,
  command usage and known limits are in the crate and module docs. Code
  documentation outranks stale issue text.
  [CONTRIBUTING.md](CONTRIBUTING.md#documentation) says what goes where.
- Why a choice was made and who approved it: the books declared in
  [.whyshelf/books.toml](.whyshelf/books.toml), the documents in `books/`.
  [CONTRIBUTING.md](CONTRIBUTING.md#working-with-the-books) says how to write
  them. `just verify common` checks them.
- Never work on `main`; one branch per issue, cut from `origin/main` after a
  fetch. `just worktree-new <type> <slug>` from the main checkout does that and
  runs `just branch-check`.
- Green means every gate (`common`, and one for each platform) passed on this
  work tree: `just check` verifies them and adds them up, and a gate that was
  not run is not a pass. [CONTRIBUTING.md](CONTRIBUTING.md#verification) says
  what each covers.
- Review a change locally before it goes up — by a person or an AI agent — and
  say in the PR body who or what reviewed it.
  [CONTRIBUTING.md](CONTRIBUTING.md#working-with-coding-agents--the-recommended-pattern)
  lists the questions a review answers.
