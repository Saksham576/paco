# Contributing to Paco

[Find a first issue](https://github.com/pacolang/paco/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22%20-label%3Aclaimed%20no%3Aassignee) · [Work in Paco or Markdown](https://github.com/pacolang/paco/issues?q=is%3Aissue%20is%3Aopen%20label%3Ano-rust-required%20-label%3Aclaimed%20no%3Aassignee) · [All community tasks](https://github.com/pacolang/paco/issues?q=is%3Aissue%20is%3Aopen%20label%3Acommunity)

Start with a change you can explain and check. If you have never worked on a compiler, try a guide example or a small Paco program that demonstrates one behavior.

| I want to… | Start here | What to check |
| --- | --- | --- |
| Improve a guide page | [Guide topics](docs/guide/) | Run the example as a reader would. |
| Test a language or library rule | [Conformance cases](tests/conformance/) | Compare the program's output with the expected output. |
| Work on the standard library | [Library source](stdlib/) and [scope](docs/ecosystem.md) | Exercise the public API in a Paco program. |
| Change a command or diagnostic | [Driver tests](compiler/paco-driver/tests/) and [diagnostic registry](docs/diagnostics/) | Check the exit status, output and any files the command touches. |
| Work on the compiler or runtime | [Architecture](docs/compiler/architecture.md) | Identify the stage responsible and test it in isolation first. |

Standalone example programs live in [pacolang/examples](https://github.com/pacolang/examples). Use this repository for examples that belong to the guide or test suite.

## Pick a task

Check the assignee, comments and linked pull requests. If the issue is available, leave a short comment with what you plan to do. If someone is already working on it, ask whether they would like help. If you need to step away, leave a note so the next person knows where to start.

- `good first issue` marks a small task with a starting point. `help wanted` includes larger changes too.
- `difficulty/easy`, `difficulty/medium` and `difficulty/hard` describe the scope. Build time varies by machine.
- `no-rust-required` means you can make the change without writing Rust. Some checks still use Cargo.
- On a `mentored` issue, ask for feedback on your approach or first draft. `claimed` means someone has started.

Found a different problem? [Search existing issues](https://github.com/pacolang/paco/issues?q=is%3Aissue) first. In a [bug report](https://github.com/pacolang/paco/issues/new?template=bug_report.yml), include the smallest reproducer, the exact command, expected and actual output, your OS and `paco --version`. For a language change, check [prior decisions](context.md) and [propose the design](https://github.com/pacolang/paco/issues/new?template=design.yml) before implementing it.

## Work from a fork

[Fork Paco](https://github.com/pacolang/paco/fork), then replace `YOUR-LOGIN` and the example branch below. Use `<type>/<issue-number>`, such as `docs/123` or `fix/456`.

```sh
git clone https://github.com/YOUR-LOGIN/paco.git
cd paco
git remote add upstream https://github.com/pacolang/paco.git
git fetch upstream
git switch -c docs/123 upstream/main
```

Read the [repository conventions](AGENTS.md) for the area you touch. Before editing Paco source, read the [language specification](docs/design/spec.md) and [decision log](context.md), then look at a nearby example.

## Check your change

Run the commands below from the repository root. Start with the smallest check that exercises your change.

### Documentation and Paco examples

For a prose edit, preview the Markdown, open the links you changed and run `git diff --check`. For an example, use a compiler matching your checkout. A [published binary](https://github.com/pacolang/paco/releases) may predate a feature on `main`.

Try a small existing case with `paco` on your `PATH` and compare the output with [expected.stdout](tests/conformance/stdlib/iter_consumers/expected.stdout).

```sh
paco run tests/conformance/stdlib/iter_consumers/input.paco
```

For a new case, follow the [directory layout](tests/conformance/stdlib/iter_consumers/). Keep the program deterministic. Write down the expected behavior before comparing it with the compiler's output.

### Local compiler and focused tests

Install [rustup](https://rustup.rs/) and a C toolchain. The [toolchain file](rust-toolchain.toml) selects the Rust version. This build uses Cranelift and skips LLVM.

```sh
cargo build --manifest-path compiler/Cargo.toml -p paco-driver --no-default-features
```

Run `compiler/target/debug/paco` (or `paco.exe` on Windows). Keep it beside `paco-compile`. To check the guide, including its fenced Paco examples, run the following command. Replace `guide::` with another module from [the test list](compiler/paco-driver/tests/main.rs) to narrow the run.

```sh
cargo test --manifest-path compiler/Cargo.toml -p paco-driver --no-default-features --test main guide::
```

For one conformance case, set the filter to its directory name. In a POSIX shell, run the following command and look for your case in the `Running test` lines. An empty selection can pass.

```sh
PACO_CONFORMANCE_FILTER=iter_consumers PACO_CONFORMANCE_LEGS=representative \
  cargo test --manifest-path compiler/Cargo.toml -p paco-driver --no-default-features --test main conformance::conformance_tests -- --exact --nocapture
```

### Full checks for code changes

The [pull request checklist](.github/pull_request_template.md) covers both workspaces. The default compiler build needs [LLVM 18.1](compiler/paco-codegen-llvm/README.md). Run the following commands in each of `compiler/` and `runtime/`.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

If a check is unavailable on your platform, say which one and why. Ask for help in the issue or open a draft PR with the output you have.

## Send a pull request

1. Keep the diff focused on one issue. For a bug, include a regression test that fails before the fix and passes with it.
2. Update the relevant spec, grammar and guide alongside behavior changes. Register diagnostic changes in [registry.toml](docs/diagnostics/registry.toml).
3. Use [Conventional Commits](https://www.conventionalcommits.org/), for example `docs(guide): explain how a local dependency resolves`. Push the branch with `git push -u origin HEAD`.
4. Open the PR against `pacolang/paco:main`. Link the issue with `Closes #123` for a complete fix or `Refs #123` for partial work. Include the commands you ran, their results and anything left out.
