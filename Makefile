PROJECT_NAME  := $(shell sed -n 's/^project_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
PROJECT_ORG   := $(shell sed -n 's/^project_org:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
INTERNAL_NAME := $(shell sed -n 's/^internal_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
ifeq ($(INTERNAL_NAME),)
INTERNAL_NAME := $(PROJECT_NAME)
endif

VERSION       ?= $(shell v=; [ -r release.txt ] && v=$$(tr -d '[:space:]' < release.txt); if [ -n "$$v" ]; then echo "$$v"; else git rev-parse --short=7 HEAD 2>/dev/null || echo devel; fi)
COMMIT_ID     := $(shell git rev-parse --short=7 HEAD 2>/dev/null || echo N/A)
BUILD_EPOCH   := $(shell date -u +%s)
OFFICIAL_SITE := $(shell [ -r site.txt ] && head -n1 site.txt || echo "$${OFFICIAL_SITE:-}")
PROJECT_TMP_DIR ?= $(if $(TMPDIR),$(TMPDIR),$(HOME)/.local/tmp)/$(PROJECT_ORG)/$(INTERNAL_NAME)
BINDIR        := $(PROJECT_TMP_DIR)/rust/bin
RELDIR        := $(PROJECT_TMP_DIR)/rust/release
CARGO_CACHE   ?= $(PROJECT_TMP_DIR)/rust/cargo
RUSTUP_CACHE  ?= $(PROJECT_TMP_DIR)/rust/rustup
SCCACHE_CACHE ?= $(PROJECT_TMP_DIR)/rust/sccache
CARGO_TARGET  ?= $(PROJECT_TMP_DIR)/rust/target
DOCKER_MEM    ?= 8g
DOCKER_CPUS   ?= 2
DOCKER_TIMEOUT ?= 3600
PROJECT_IMAGE := casjaysdev/rust:latest

RUST_DOCKER := timeout -k 30 $(DOCKER_TIMEOUT) docker run --rm --no-healthcheck \
	--name $(PROJECT_NAME)-$$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8) \
	--memory=$(DOCKER_MEM) --cpus=$(DOCKER_CPUS) \
	-e RUSTC_WRAPPER=sccache -e PROJECT_TMP_DIR=$(PROJECT_TMP_DIR) \
	-v "$(PWD)":/app -v $(PROJECT_TMP_DIR):$(PROJECT_TMP_DIR) \
	-v $(CARGO_CACHE):/usr/local/share/cargo \
	-v $(RUSTUP_CACHE):/usr/local/share/rustup \
	-v $(SCCACHE_CACHE):/root/.cache/sccache \
	-v $(CARGO_TARGET):/app/target -w /app $(PROJECT_IMAGE)

.PHONY: build release docker test lint clean help

help:
	@printf '%s\n' 'Targets: build release docker test clean help'

build:
	@mkdir -p $(PROJECT_TMP_DIR) $(CARGO_CACHE) $(RUSTUP_CACHE) $(SCCACHE_CACHE) $(CARGO_TARGET) $(BINDIR)
	$(RUST_DOCKER) sh -c 'cargo build --bin $(PROJECT_NAME) && cp target/debug/$(PROJECT_NAME) $(BINDIR)/$(PROJECT_NAME)'

release:
	@mkdir -p $(PROJECT_TMP_DIR) $(CARGO_CACHE) $(RUSTUP_CACHE) $(SCCACHE_CACHE) $(CARGO_TARGET) $(RELDIR)
	$(RUST_DOCKER) sh -c 'set -eu; export VERSION=$(VERSION) COMMIT_ID=$(COMMIT_ID) BUILD_EPOCH=$(BUILD_EPOCH); for item in x86_64-unknown-linux-musl:linux-amd64 aarch64-unknown-linux-musl:linux-arm64 x86_64-pc-windows-gnu:windows-amd64.exe aarch64-pc-windows-gnullvm:windows-arm64.exe x86_64-apple-darwin:darwin-amd64 aarch64-apple-darwin:darwin-arm64; do target=$${item%%:*}; artifact=$${item#*:}; cargo --config .cargo/release-paths.toml zigbuild --release --target $$target --bin $(PROJECT_NAME); cp target/$$target/release/$(PROJECT_NAME)$$(case $$target in *windows*) echo .exe;; esac) $(RELDIR)/$(PROJECT_NAME)-$$artifact; done; cd $(RELDIR); sha256sum $(PROJECT_NAME)-linux-amd64 $(PROJECT_NAME)-linux-arm64 $(PROJECT_NAME)-windows-amd64.exe $(PROJECT_NAME)-windows-arm64.exe $(PROJECT_NAME)-darwin-amd64 $(PROJECT_NAME)-darwin-arm64 > sha256.txt; sha512sum $(PROJECT_NAME)-linux-amd64 $(PROJECT_NAME)-linux-arm64 $(PROJECT_NAME)-windows-amd64.exe $(PROJECT_NAME)-windows-arm64.exe $(PROJECT_NAME)-darwin-amd64 $(PROJECT_NAME)-darwin-arm64 > sha512.txt'

docker:
	docker build -f docker/Dockerfile --build-arg PROJECT_ORG=$(PROJECT_ORG) --build-arg PROJECT_NAME=$(PROJECT_NAME) --build-arg VERSION=$(VERSION) --build-arg COMMIT_ID=$(COMMIT_ID) --build-arg BUILD_EPOCH=$(BUILD_EPOCH) -t $(PROJECT_NAME):latest .

test:
	@mkdir -p $(PROJECT_TMP_DIR) $(CARGO_CACHE) $(RUSTUP_CACHE) $(SCCACHE_CACHE) $(CARGO_TARGET)
	$(RUST_DOCKER) sh -c 'cargo fmt --all --check && cargo clippy --workspace --all-targets --all-features -- -D warnings && cargo audit && cargo deny check licenses advisories bans sources && shellcheck docker/rootfs/usr/local/bin/entrypoint.sh && shfmt -d -i 2 -ci docker/rootfs/usr/local/bin/entrypoint.sh && cargo test --workspace --all-features --no-fail-fast'

lint:
	@mkdir -p $(PROJECT_TMP_DIR) $(CARGO_CACHE) $(RUSTUP_CACHE) $(SCCACHE_CACHE) $(CARGO_TARGET)
	$(RUST_DOCKER) sh -c 'cargo fmt --all --check && cargo clippy --workspace --all-targets --all-features -- -D warnings && cargo audit && cargo deny check licenses advisories bans sources && shellcheck docker/rootfs/usr/local/bin/entrypoint.sh && shfmt -d -i 2 -ci docker/rootfs/usr/local/bin/entrypoint.sh'

clean:
	@if [ -d "$(BINDIR)" ]; then rm -r -- "$(BINDIR)"; fi
	@if [ -d "$(RELDIR)" ]; then rm -r -- "$(RELDIR)"; fi
