# Use bash from PATH instead of /bin/sh — uniform behaviour on macOS/Linux/CI.
SHELL := /usr/bin/env bash
# -e fail on first error, -u error on unset vars, -o pipefail propagate pipe failures.
.SHELLFLAGS := -euo pipefail -c
# `make` with no target shows help, not the first recipe.
.DEFAULT_GOAL := help

UV ?= uv
# The toolchain is pinned in rust-toolchain.toml.
CARGO ?= cargo

# The Python the executable embeds. `tests/fixtures` is test data, not code.
LINT_PATHS ?= src/python tests/python scripts corpus
TY_PATHS ?= src/python tests/python scripts corpus

.PHONY: help check lint.fix lint.check type test rust.fmt rust.fmt.check rust.lint rust.test rust.doc

help: ## Show this help
	@awk 'BEGIN {FS = ":.*##"; printf "Usage: make <target>\n\nTargets:\n"} \
	/^[a-zA-Z_.-]+:.*##/ {printf "\033[36m%-16s\033[0m %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: lint.check type test rust.fmt.check rust.lint rust.test rust.doc ## Run every gate CI runs

# `--only-group`, not `--group`: `--group` makes uv build the maturin project, which compiles Rust
# for every Python gate.
lint.fix: ## Format and autofix the Python code with ruff (LINT_PATHS)
	@$(UV) run --only-group lint ruff format $(LINT_PATHS)
	@$(UV) run --only-group lint ruff check --fix $(LINT_PATHS)

lint.check: ## Check formatting and lint rules with ruff (LINT_PATHS) — CI mode
	@$(UV) run --only-group lint ruff format --check $(LINT_PATHS)
	@$(UV) run --only-group lint ruff check $(LINT_PATHS)

type: ## Check types with ty (TY_PATHS)
	@# Both groups: the plugin imports pytest, which only the `test` group installs.
	@$(UV) run --only-group type --only-group test ty check $(TY_PATHS)

test: ## Run the Python tests of the embedded plugin and sitecustomize (pytest, tests/python)
	@$(UV) run --only-group test pytest

# `--locked` everywhere so no gate re-resolves the committed Cargo.lock.

rust.fmt: ## Format the Rust code with rustfmt
	@$(CARGO) fmt

rust.fmt.check: ## Check Rust formatting without writing (CI mode)
	@$(CARGO) fmt --check

rust.lint: ## Lint the Rust code with clippy, warnings are errors
	@$(CARGO) clippy --all-targets --locked -- -D warnings

rust.test: ## Run the Rust tests
	@$(CARGO) test --locked

# `cargo doc` exits 0 on broken intra-doc links; `-D warnings` makes them fail.
rust.doc: ## Build the rustdoc and fail on any warning
	@RUSTDOCFLAGS="-D warnings" $(CARGO) doc --locked --no-deps --document-private-items
