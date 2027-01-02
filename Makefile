PREFIX ?= $(HOME)/.local
DESTDIR ?=
DUPLICATE_BASE ?= HEAD
IMPORT_BASE ?= HEAD
JSCPD = pnpm dlx jscpd@5.4.3
DUPLICATE_ARGS = src crates compat tests shell-integration packaging \
	--format rust,python,javascript,bash,lua,c --min-lines 8 --min-tokens 70 --fail-on-empty
PYTHON_SOURCES = tests packaging
SECURITY_SOURCES = build.rs src crates compat/xim-ctext/src
SEMGREP_SCAN = semgrep scan --metrics=off --disable-version-check --strict
MUTATION_TARGETS = mutation-workspace mutation-terminal mutation-remote mutation-workflows mutation-desktop
MUTATION_OUTPUT ?= target/mutation
MUTATION_PACKAGES = --package rexorz
MUTATION_FLAGS ?=

.PHONY: build dev check-dev install share check guardrails check-imports lint lint-fast clippy test duplicates duplicate-check security security-static security-deps mutation $(MUTATION_TARGETS) install-hooks

build:
	cargo build --release --locked --features desktop --bins

dev:
	cargo build --locked --features desktop --bins

check-dev: lint-fast
	cargo check --locked --workspace --all-targets --all-features

share: build
	bash packaging/share.sh

check: security-static lint duplicate-check test

test:
	cargo test --release --locked --workspace --all-features -- --test-threads=1

lint: lint-fast clippy

guardrails: check-imports
	cargo clippy --locked --workspace --all-features --lib --bins --no-deps

check-imports:
	bash scripts/check-super-globs "$(IMPORT_BASE)"

lint-fast: check-imports
	cargo fmt --all --check
	ruff check --no-cache $(PYTHON_SOURCES)
	ruff format --no-cache --check $(PYTHON_SOURCES)
	bash scripts/check-syntax

clippy:
	cargo clippy --release --locked --workspace --all-targets --all-features -- -D warnings
	cargo clippy --release --locked --workspace --no-default-features -- -D warnings

duplicates:
	$(JSCPD) $(DUPLICATE_ARGS) --reporters console,json --output target/jscpd

duplicate-check:
	@$(JSCPD) $(DUPLICATE_ARGS) --baseline-from-ref "$(DUPLICATE_BASE)" \
		--fail-on-new-clones --reporters silent || \
		$(JSCPD) $(DUPLICATE_ARGS) --baseline-from-ref "$(DUPLICATE_BASE)" \
		--fail-on-new-clones --reporters console

security: security-static security-deps

security-static:
	$(SEMGREP_SCAN) --test security
	$(SEMGREP_SCAN) --config security/rules.yml --error --disable-nosem $(SECURITY_SOURCES)

security-deps:
	cargo deny --locked --all-features check advisories

mutation:
ifdef MUTATION_ARGS
	mkdir -p "$(MUTATION_OUTPUT)"
	RUST_TEST_THREADS=1 cargo mutants --package rexorz --output "$(MUTATION_OUTPUT)" $(MUTATION_FLAGS) $(MUTATION_ARGS)
else
	$(MAKE) --keep-going $(MUTATION_TARGETS)
endif

mutation-workspace: MUTATION_PACKAGES = --package rex-api --test-package rex-api --test-package rexorz
mutation-workspace: MUTATION_FILES = crates/rex-api/src/workspace/{layout,session_layout}{.rs,/**} \
	crates/rex-api/src/workspace/{navigation,program_resume,scratchpads}.rs
mutation-workspace: MUTATION_TESTS = --lib --test workspace --test layout_actions --test floating --test workspace_setup

mutation-terminal: MUTATION_PACKAGES = --package rexorz --package rex-api --package rex-terminal-model \
	--test-package rex-api --test-package rexorz --test-package rex-terminal-model
mutation-terminal: MUTATION_FILES = crates/rex-api/src/connection.rs crates/rex-api/src/connection/terminal_socket.rs \
	crates/rex-terminal-model/src/{lib,stream}.rs crates/rex-api/src/history.rs src/main.rs
mutation-terminal: MUTATION_TESTS = --lib --test headless --test history --test replay --test terminal_preferences

mutation-remote: MUTATION_PACKAGES = --package rexorz --package rex-config --test-package rexorz --test-package rex-config
mutation-remote: MUTATION_FILES = src/remote.rs src/remote/{askpass,hosts,reconnect}.rs crates/rex-config/src/hosts.rs
mutation-remote: MUTATION_TESTS = --lib --test remote --test host_actions

mutation-workflows: MUTATION_FILES = src/workflow.rs
mutation-workflows: MUTATION_TESTS = --test headless workflow

mutation-desktop: MUTATION_FILES = src/bin/desktop/workspace/workspace_ui/{pane_drag,floating,custom_actions}.rs src/remote/https.rs
mutation-desktop: MUTATION_FILTER = --re '\b(Zone::at|accepts_pane_drop|floating_snap|adjusted|finish_floating|run_custom_action|run_workflow)\b' \
	--re '^src/remote/https\.rs:'
mutation-desktop: MUTATION_BUILD = --features desktop --profile release
mutation-desktop: MUTATION_TESTS = --bin rexorz --test desktop_mutation -- --include-ignored --skip grid_capture_timings

$(MUTATION_TARGETS):
	mkdir -p "$(MUTATION_OUTPUT)"
	RUST_TEST_THREADS=1 cargo mutants $(MUTATION_PACKAGES) --output "$(MUTATION_OUTPUT)/$(@:mutation-%=%)" \
		$(MUTATION_BUILD) $(foreach file,$(MUTATION_FILES),--file '$(file)') $(MUTATION_FILTER) $(MUTATION_FLAGS) -- $(MUTATION_TESTS)

install-hooks:
	git config --local core.hooksPath .githooks

install: build
	install -Dm755 target/release/rexorz "$(DESTDIR)$(PREFIX)/bin/rexorz"
	install -Dm755 target/release/rexorz-headless "$(DESTDIR)$(PREFIX)/bin/rexorz-headless"
	install -Dm644 assets/fonts/LICENSES.txt "$(DESTDIR)$(PREFIX)/share/licenses/rexorz/fonts.txt"
	install -Dm644 shell-integration/login.sh "$(DESTDIR)$(PREFIX)/share/rexorz/shell-integration/login.sh"
	install -Dm644 shell-integration/login.bash "$(DESTDIR)$(PREFIX)/share/rexorz/shell-integration/login.bash"
	install -Dm644 shell-integration/rex.bash "$(DESTDIR)$(PREFIX)/share/rexorz/shell-integration/rex.bash"
	install -Dm644 packaging/rexorz.desktop "$(DESTDIR)$(PREFIX)/share/applications/io.github.gubarz.Rexorz.desktop"
	install -Dm644 packaging/rexorz.png "$(DESTDIR)$(PREFIX)/share/icons/hicolor/256x256/apps/rexorz.png"
