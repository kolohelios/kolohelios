# `shaka`

Build and repository tooling for the kolohelios monorepo. `shaka` is a Rust
command-line tool that consolidates the workflows that would otherwise
live as a collection of shell scripts: project metadata validation,
`justfile` generation, commit linting, `jj`/PR helpers, `jj` workspace
management, and the single CI gate (`shaka preflight`).

## Running

Inside any project's devshell (`direnv` / `nix develop`), `shaka` is
on `$PATH` and resolves from any `cwd`:

```
shaka <subcommand>
```

The shim ships from `kolohelios-nix.lib.workflowPackages`. For
cold-start invocations (outside any devshell), call the wrapper
directly from the repo root:

```
tools/shaka/bin/shaka <subcommand>
```

The wrapper enters this project's nix devshell so `shaka` inherits its
runtime dependencies (`cue`, `jj`, `git`, `just`, `jq`, `cargo-llvm-cov`
on Linux), then runs an incremental `cargo build` (no-op when nothing has
changed) and exec's the debug binary.

## Subcommands

- `preflight` — runs every CI check locally; CI runs the same command, so
  local and CI cannot drift. `--since <ref>` scopes checks to changed paths.
- `project schema-check` — validates every `project.cue` against the shared
  CUE schema.
- `project generate-justfiles [--check]` — regenerates per-project
  `justfile`s from each `project.cue`. `--check` fails on drift.
- `project audit` — structural audit (README/.gitignore presence, rust test
  presence, coverage threshold sanity). Rust worker migrations reject
  `new_classes` in favor of `new_sqlite_classes` for free-plan compatibility.
- `notes verify [--repair --wait]` — scan the shared vault index and heal
  stale artifacts without overwriting hot edits. `notes webhook-install`
  configures signed push delivery; `notes search [--semantic]` searches the
  index. See [the operator guide](../../services/notes-sync/docs/drift-and-search.md).
- `commit lint -r <revset>` — enforces conventional commit format, title
  length, body wrap, and atomicity.
- `repo sync|send|pr|audit|status` — `jj`/PR workflow helpers.
- `workspace new|list|forget|status|cleanup` — `jj` workspace management
  for parallel work.
  `new` recovers a stale invoking workspace using native safeguards;
  conflicts or divergent recovery revisions stop creation for inspection.
  `jj` retains local edits, including in recovery revisions.

See `shaka <subcommand> --help` for full options.

## Auditing other repositories

`shaka repo audit` is a generic GitHub repo-settings auditor: any repo
that wants to use it authors a `.shaka/repo.cue` describing its desired
GitHub configuration (default branch, merge modes, branch protection
status checks, `ruleset` rules, `Dependabot` toggle), and the command
reports drift between the policy and the live repo. `--fix` PATCHes the
divergent settings back to policy values. The schema lives at
`tools/shaka/schema/repo-policy-schema.cue` in this repo; optional
groups (`branchProtection`, `rulesets`, `security`, `issues`) can be
omitted entirely to opt out of audit dimensions a particular repo
doesn't enforce — typical for personal repos without branch protection.

Outside the kolohelios devshell, run `shaka` directly from FlakeHub:

```
nix run https://flakehub.com/f/kolohelios/shaka/*.tar.gz -- repo audit
```

Run from anywhere inside the target repo's working copy; the loader
walks upward looking for `.shaka/repo.cue`. The wrapped binary already
ships `cue`, `jj`, `git`, and `gh` on its `PATH`, so external consumers
don't need a devshell. Pass `--repo owner/name` if `jj git remote list`
can't auto-detect the GitHub repo (for example, plain-git checkouts
without a colocated `.jj`).

## Generated validation CI for standalone consumers

A project at `<slot>/<name>/project.cue` can opt into validation without
publishing a package or checking out the monorepo:

```cue
ci: validate: {}
```

Run `shaka ci generate-workflows` from the consumer repository root. It emits
`.github/workflows/<name>-validate.yml`, whose required-check name is
`<name> validate`. Declare that name in `.shaka/repo.cue` when enabling branch
protection. This is independent of `ci.build` and `ci.deploy`; existing
workflows are unchanged unless a project opts in.

The generated workflow uses `nix develop ./<slot>/<name>` to initialize
colocated `jj`, lint PR commits, and run **repo-wide** `shaka preflight` from the
repository root. Choose one project as the repository's CI tooling entry point;
its devshell must supply the packaged FlakeHub `shaka` (ahead of the monorepo-only
`workflowPackages` shim) and tools for all applicable repo-level checks, such as
`actionlint` and `taplo`. Preflight enters each project's own devshell for
`just validate`, so project-specific build tools stay project-local.

To select a smaller validation shell instead of the default devshell:

```cue
ci: validate: shell: "ci"
```

Shell names must match `[A-Za-z][A-Za-z0-9_-]*` (ASCII); empty names,
attribute paths, whitespace, and Nix expressions are rejected. The generated
workflow uses the quoted installable `'./<slot>/<name>#ci'` for **all three**
commands (`jj` setup, commit lint, and preflight). Independently, preflight reads
each project's own `ci.validate.shell` and invokes
`nix develop .#ci --command just validate` in that project's directory using
separate arguments, not a shell command string. Other projects still use their
own selection or the default shell. Omitting `shell` preserves the existing
commands and generated YAML. A missing named shell fails validation; there is
no fallback or skipped check. The selected shell must supply the same required
validation tools; this option does not change checks, cache trust, or runners.

Every PR, push to main, and manual dispatch runs the workflow without path
filters. Required checks therefore report even on policy- or workflow-only
changes. Only read access to repository contents and OIDC access for FlakeHub
are granted; no App token, application secrets, or publishing is required.

Preflight enforces `shaka ci generate-workflows --check` and
`shaka ci audit-workflows`: manual edits to generated YAML or unaccounted
workflow files fail the gate. Hand-authored reusable workflows and event-driven
automation remain explicit exceptions via `.shaka/repo.cue`'s
`handAuthoredWorkflows` (or Shaka's built-in allowlist). When migrating a
handwritten validation workflow, remove its exception and old YAML, and retain
its checks in the project's local validation recipes.

## Development

```
nix develop . --command just validate
```

runs the same fmt/clippy/test/coverage/flake checks CI runs for this project.

## Error handling

`shaka` uses [`snafu`](https://docs.rs/snafu) for all per-module error
types. New subcommands and modules should follow the same pattern rather
than rolling a hand-written struct + `Display` + `From<io::Error>` `impl`s
(the form every existing error used before #252).

A new error type looks like:

```rust
use snafu::{ResultExt, Snafu};

#[derive(Debug, Snafu)]
#[snafu(visibility(pub(crate)))]
pub enum MyError {
    #[snafu(display("failed to run foo: {source}"))]
    Spawn { source: std::io::Error },

    #[snafu(display("foo {command}: {stderr}"))]
    FooCommand { command: String, stderr: String },

    #[snafu(display("failed to parse JSON from {context}: {source}"))]
    JsonParse {
        context: String,
        source: serde_json::Error,
    },
}
```

Conventions:

- One variant per *user-distinguishable* failure mode, not per call site.
  Two call sites that produce identical user messages collapse into one
  variant.
- Wrap underlying errors with `source: SomeError` rather than baking them
  into a `format!` string. `std::error::Error::source()` then walks the
  cause chain — see
  `object_store::registry::tests::parse_project_error_exposes_serde_source`
  for the canonical test.
- Use `.context(SomeSnafu { ... })` for eager arguments,
  `.with_context(|_| SomeSnafu { ... })` when the context selector
  contains a `format!` call (so the allocation only happens on the error
  path).
- Mark the `enum` `#[snafu(visibility(pub(crate)))]` so cross-module callers
  can construct the context selectors when they shell out via the same
  helper but need to fail with the wrapped error type.
