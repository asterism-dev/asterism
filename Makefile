DESKTOP := apps/desktop
# Separate home so the dev app runs its own daemon next to the installed app.
DEV_HOME ?= $(HOME)/.asterism-dev
# Give a second dev instance its own port and home, e.g. make dev DEV_PORT=1430 DEV_HOME=~/.asterism-dev2
DEV_PORT ?= 1420
# Shown instead of the hostname, e.g. make dev DEV_NAME=demo for screenshots
DEV_NAME ?=
APP := target/release/bundle/macos/asterism.app

.PHONY: dev dev-stop build open test lint docs machine-bins

dev:
	@# tauri dev compiles the app while beforeDevCommand still builds the sidecars, so build them first.
	@# The bundle.resources path is checked when tauri compiles, so dist-mobile must exist before beforeDevCommand runs.
	cd $(DESKTOP) && npm run sidecars && npm run build:mobile && ASTERISM_HOME=$(DEV_HOME) ASTERISM_DEV_PORT=$(DEV_PORT) ASTERISM_NODE_NAME=$(DEV_NAME) ASTERISM_MOBILE_DIR=$(CURDIR)/$(DESKTOP)/dist-mobile ASTERISM_MACHINE_BINS=$(CURDIR)/target/machine npm run tauri dev -- \
		--config '{"build":{"devUrl":"http://localhost:$(DEV_PORT)"}}'

dev-stop:
	@# The daemon drops a request whose client hangs up before the reply, so keep nc connected briefly.
	@(printf '{"jsonrpc":"2.0","id":1,"method":"shutdown","params":null}\n'; sleep 1) | nc -U $(DEV_HOME)/asterismd.sock >/dev/null 2>&1 || true

build:
	cd $(DESKTOP) && npx tauri build

machine-bins:
	./scripts/build-machine-bins.sh

open:
	open $(APP)

test:
	cargo test --features test-fixtures
	node --test crates/asterism/plugins/agents/ui/tree.test.mjs
	cd $(DESKTOP) && npm test

lint:
	cd $(DESKTOP) && npm run sidecars && npm run build:mobile && npm run typecheck && npm run lint && npm run format:check
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --features test-fixtures -- -D warnings

docs:
	uvx zensical==0.0.68 serve
