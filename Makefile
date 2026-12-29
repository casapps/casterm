PROJECT_NAME  := $(shell sed -n 's/^project_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
PROJECT_ORG   := $(shell sed -n 's/^project_org:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
INTERNAL_NAME := $(shell sed -n 's/^internal_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
ifeq ($(INTERNAL_NAME),)
INTERNAL_NAME := $(PROJECT_NAME)
endif

VERSION       ?= $(shell v=; [ -r release.txt ] && v=$$(tr -d '[:space:]' < release.txt); if [ -n "$$v" ]; then echo "$$v"; else git rev-parse --short=7 HEAD 2>/dev/null || echo devel; fi)
COMMIT_ID     := $(shell git rev-parse --short=7 HEAD 2>/dev/null || echo N/A)
BUILD_EPOCH   := $(shell date -u +%s)
BUILD_DATE    := $(shell date -u -d @$(BUILD_EPOCH) +'%Y-%m-%dT%H:%M:%SZ')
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
COVERAGE_MINIMUM ?= $(shell value=$$(sed -n 's/^[[:space:]]*coverage_minimum:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]'); if [ -n "$$value" ]; then echo "$$value"; else echo 60; fi)
ifeq ($(shell test "$(COVERAGE_MINIMUM)" -ge 60 2>/dev/null && echo valid),)
$(error COVERAGE_MINIMUM must be an integer of at least 60)
endif
REGISTRY ?= ghcr.io/$(shell printf '%s/%s' '$(PROJECT_ORG)' '$(INTERNAL_NAME)' | tr '[:upper:]' '[:lower:]')
PLATFORM_REPO_URL := https://github.com/$(PROJECT_ORG)/$(INTERNAL_NAME)
DOCS_URL ?= $(PLATFORM_REPO_URL)/tree/main/docs
PROJECT_IMAGE := casjaysdev/rust:latest

RUST_DOCKER := timeout -k 30 $(DOCKER_TIMEOUT) docker run --rm --no-healthcheck \
	--name $(PROJECT_NAME)-$$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8) \
	--memory=$(DOCKER_MEM) --cpus=$(DOCKER_CPUS) \
	-e RUSTC_WRAPPER=sccache -e PROJECT_TMP_DIR=$(PROJECT_TMP_DIR) \
	-e CARGO_HOME=/usr/local/share/cargo -e CARGO_TARGET_DIR=/app/target \
	-e RUSTUP_HOME=/usr/local/share/rustup -e SCCACHE_DIR=/root/.cache/sccache \
	-v "$(PWD)":/app -v $(PROJECT_TMP_DIR):$(PROJECT_TMP_DIR) \
	-v $(CARGO_CACHE)/registry:/usr/local/share/cargo/registry \
	-v $(CARGO_CACHE)/git:/usr/local/share/cargo/git \
	-v $(RUSTUP_CACHE):/usr/local/share/rustup \
	-v $(SCCACHE_CACHE):/root/.cache/sccache \
	-v $(CARGO_TARGET):/app/target -w /app $(PROJECT_IMAGE)

.PHONY: build release docker test clean help
.DEFAULT_GOAL := help

help:
	@printf '%s\n' 'Targets: build release docker test clean help'

build: clean
	@mkdir -p $(PROJECT_TMP_DIR) $(CARGO_CACHE) $(RUSTUP_CACHE) $(SCCACHE_CACHE) $(CARGO_TARGET) $(BINDIR)
	$(RUST_DOCKER) sh -c 'set -e; mkdir -p /app/target/mingw-links /app/target/mingw-links-arm64; ln -sf /usr/x86_64-w64-mingw32/lib/libkernel32.a /app/target/mingw-links/libKernel32.a; ln -sf /usr/x86_64-w64-mingw32/lib/libadvapi32.a /app/target/mingw-links/libAdvapi32.a; zig dlltool -m arm64 -d /usr/lib/zig/libc/mingw/lib32/kernel32.def -l /app/target/mingw-links-arm64/libKernel32.a; zig dlltool -m arm64 -d /usr/lib/zig/libc/mingw/lib32/advapi32.def -l /app/target/mingw-links-arm64/libAdvapi32.a; ln -sf /app/target/mingw-links-arm64/libKernel32.a /usr/local/lib/windows-arm64/libKernel32.a; ln -sf /app/target/mingw-links-arm64/libAdvapi32.a /usr/local/lib/windows-arm64/libAdvapi32.a; export CC_KNOWN_WRAPPER_CUSTOM=zig CC_aarch64_pc_windows_gnullvm="zig cc -target aarch64-windows-gnu" CFLAGS_aarch64_pc_windows_gnullvm=-fno-sanitize=undefined CC_x86_64_unknown_freebsd="zig cc -target x86_64-freebsd" CFLAGS_x86_64_unknown_freebsd=-fno-sanitize=undefined; for platform in linux/amd64 linux/arm64 darwin/amd64 darwin/arm64 windows/amd64 windows/arm64 freebsd/amd64; do os=$${platform%/*}; arch=$${platform#*/}; case "$$platform" in linux/amd64) target=x86_64-unknown-linux-musl ;; linux/arm64) target=aarch64-unknown-linux-musl ;; darwin/amd64) target=x86_64-apple-darwin ;; darwin/arm64) target=aarch64-apple-darwin ;; windows/amd64) target=x86_64-pc-windows-gnu ;; windows/arm64) target=aarch64-pc-windows-gnullvm ;; freebsd/amd64) target=x86_64-unknown-freebsd ;; esac; ext=; [ "$$os" = windows ] && ext=.exe || true; rustup target add "$$target" >/dev/null; if [ "$$target" = x86_64-pc-windows-gnu ]; then cargo rustc --bin $(PROJECT_NAME) --target "$$target" -- -L native=/app/target/mingw-links; elif [ "$$target" = x86_64-unknown-freebsd ]; then AWS_LC_SYS_NO_ASM=1 cargo zigbuild --bin $(PROJECT_NAME) --target "$$target"; else cargo zigbuild --bin $(PROJECT_NAME) --target "$$target"; fi; cp "target/$$target/debug/$(PROJECT_NAME)$$ext" "$(BINDIR)/$(PROJECT_NAME)-$$os-$$arch$$ext"; done; cp "$(BINDIR)/$(PROJECT_NAME)-linux-amd64" "$(BINDIR)/$(PROJECT_NAME)"'

release:
	@mkdir -p $(PROJECT_TMP_DIR) $(CARGO_CACHE) $(RUSTUP_CACHE) $(SCCACHE_CACHE) $(CARGO_TARGET) $(RELDIR)
	@if [ -d "$(RELDIR)" ]; then rm -r -- "$(RELDIR)"; fi
	@mkdir -p $(RELDIR)
	$(RUST_DOCKER) sh -c 'set -eu; mkdir -p /app/target/mingw-links /app/target/mingw-links-arm64; ln -sf /usr/x86_64-w64-mingw32/lib/libkernel32.a /app/target/mingw-links/libKernel32.a; ln -sf /usr/x86_64-w64-mingw32/lib/libadvapi32.a /app/target/mingw-links/libAdvapi32.a; zig dlltool -m arm64 -d /usr/lib/zig/libc/mingw/lib32/kernel32.def -l /app/target/mingw-links-arm64/libKernel32.a; zig dlltool -m arm64 -d /usr/lib/zig/libc/mingw/lib32/advapi32.def -l /app/target/mingw-links-arm64/libAdvapi32.a; ln -sf /app/target/mingw-links-arm64/libKernel32.a /usr/local/lib/windows-arm64/libKernel32.a; ln -sf /app/target/mingw-links-arm64/libAdvapi32.a /usr/local/lib/windows-arm64/libAdvapi32.a; export CC_KNOWN_WRAPPER_CUSTOM=zig CC_aarch64_pc_windows_gnullvm="zig cc -target aarch64-windows-gnu" CFLAGS_aarch64_pc_windows_gnullvm=-fno-sanitize=undefined CC_x86_64_unknown_freebsd="zig cc -target x86_64-freebsd" CFLAGS_x86_64_unknown_freebsd=-fno-sanitize=undefined VERSION=$(VERSION) COMMIT_ID=$(COMMIT_ID) BUILD_EPOCH=$(BUILD_EPOCH); for item in x86_64-unknown-linux-musl:linux-amd64 aarch64-unknown-linux-musl:linux-arm64 x86_64-pc-windows-gnu:windows-amd64.exe aarch64-pc-windows-gnullvm:windows-arm64.exe x86_64-apple-darwin:darwin-amd64 aarch64-apple-darwin:darwin-arm64 x86_64-unknown-freebsd:freebsd-amd64; do target=$${item%%:*}; artifact=$${item#*:}; rustup target add "$$target" >/dev/null; if [ "$$target" = x86_64-pc-windows-gnu ]; then cargo --config .cargo/release-paths.toml rustc --release --target $$target --bin $(PROJECT_NAME) -- -L native=/app/target/mingw-links; elif [ "$$target" = x86_64-unknown-freebsd ]; then AWS_LC_SYS_NO_ASM=1 cargo --config .cargo/release-paths.toml zigbuild --release --target $$target --bin $(PROJECT_NAME); else cargo --config .cargo/release-paths.toml zigbuild --release --target $$target --bin $(PROJECT_NAME); fi; cp target/$$target/release/$(PROJECT_NAME)$$(case $$target in *windows*) echo .exe;; esac) $(RELDIR)/$(PROJECT_NAME)-$$artifact; done; for item in x86_64-unknown-linux-gnu:linux-amd64 aarch64-unknown-linux-gnu:linux-arm64 x86_64-apple-darwin:darwin-amd64 aarch64-apple-darwin:darwin-arm64 x86_64-pc-windows-gnu:windows-amd64.exe aarch64-pc-windows-gnullvm:windows-arm64.exe; do target=$${item%%:*}; artifact=$${item#*:}; rustup target add "$$target" >/dev/null; if [ "$$target" = x86_64-pc-windows-gnu ]; then cargo --config .cargo/release-paths.toml rustc --release --features gui --target $$target --bin $(PROJECT_NAME) -- -L native=/app/target/mingw-links; else cargo --config .cargo/release-paths.toml zigbuild --release --features gui --target $$target --bin $(PROJECT_NAME); fi; cp target/$$target/release/$(PROJECT_NAME)$$(case $$target in *windows*) echo .exe;; esac) $(RELDIR)/$(PROJECT_NAME)-gui-$$artifact; done; mkdir -p "$(PROJECT_TMP_DIR)/runs"; SBOM_DIR=$$(mktemp -d "$(PROJECT_TMP_DIR)/runs/$(INTERNAL_NAME)-XXXXXX"); trap '\''rm -r -- "$$SBOM_DIR"'\'' EXIT; mkdir -p "$$SBOM_DIR/xtask"; cp Cargo.toml Cargo.lock build.rs "$$SBOM_DIR/"; cp -R src "$$SBOM_DIR/src"; cp xtask/Cargo.toml "$$SBOM_DIR/xtask/"; cp -R xtask/src "$$SBOM_DIR/xtask/src"; (cd "$$SBOM_DIR" && cargo cyclonedx --format json --override-filename bom); cp "$$SBOM_DIR/bom.json" "$(RELDIR)/$(PROJECT_NAME)-sbom.json"'
	@printf '%s\n' '$(VERSION)' > "$(RELDIR)/version.txt"
	@tar --exclude='.git' --exclude='.github' --exclude='.gitea' --exclude='.forgejo' --exclude='.claude' --exclude='.cursor' --exclude='.windsurf' --exclude='target' --exclude='binaries' --exclude='releases' --exclude='volumes' --exclude='*.tar.gz' -czf "$(RELDIR)/$(PROJECT_NAME)-$(VERSION)-source.tar.gz" .
	@cd "$(RELDIR)" && FILES="$$(ls)" && sha256sum $$FILES > sha256.txt && sha512sum $$FILES > sha512.txt

docker:
	docker buildx build -f docker/Dockerfile --load --build-arg PROJECT_ORG=$(PROJECT_ORG) --build-arg PROJECT_NAME=$(PROJECT_NAME) --build-arg VERSION=$(VERSION) --build-arg COMMIT_ID=$(COMMIT_ID) --build-arg BUILD_EPOCH=$(BUILD_EPOCH) --annotation manifest:maintainer=$(PROJECT_ORG) --annotation manifest:org.opencontainers.image.vendor=$(PROJECT_ORG) --annotation manifest:org.opencontainers.image.authors=$(PROJECT_ORG) --annotation manifest:org.opencontainers.image.title=$(PROJECT_NAME) --annotation manifest:org.opencontainers.image.base.name=$(PROJECT_NAME) --annotation 'manifest:org.opencontainers.image.description=$(PROJECT_NAME) terminal application' --annotation manifest:org.opencontainers.image.licenses=GPL-3.0-or-later --annotation manifest:org.opencontainers.image.created=$(BUILD_DATE) --annotation manifest:org.opencontainers.image.version=$(VERSION) --annotation manifest:org.opencontainers.image.schema-version=$(VERSION) --annotation manifest:org.opencontainers.image.revision=$(COMMIT_ID) --annotation manifest:org.opencontainers.image.url=$(PLATFORM_REPO_URL) --annotation manifest:org.opencontainers.image.source=$(PLATFORM_REPO_URL) --annotation manifest:org.opencontainers.image.documentation=$(DOCS_URL) --annotation manifest:org.opencontainers.image.vcs-type=Git --annotation manifest:com.github.containers.toolbox=false -t $(REGISTRY):$(VERSION) -t $(REGISTRY):latest .
	$(PWD)/tests/image_check.sh $(REGISTRY):latest

test:
	@mkdir -p $(PROJECT_TMP_DIR) $(CARGO_CACHE) $(RUSTUP_CACHE) $(SCCACHE_CACHE) $(CARGO_TARGET)
	$(RUST_DOCKER) sh -c 'set -e; mkdir -p "$(PROJECT_TMP_DIR)/runs"; if [ -n "$(COVERAGE_DIR)" ]; then COVDIR="$(COVERAGE_DIR)"; mkdir -p "$$COVDIR"; else COVDIR=$$(mktemp -d "$(PROJECT_TMP_DIR)/runs/$(INTERNAL_NAME)-XXXXXX"); trap '\''rm -r -- "$$COVDIR"'\'' EXIT; fi; export TMPDIR="$$COVDIR"; cargo fmt --all -- --check; cargo clippy --workspace --all-targets --all-features -- -D warnings; cargo doc --workspace --no-deps; cargo audit; cargo deny check licenses advisories bans sources; bash scripts/verify-licenses.sh; shellcheck tests/*.sh docker/rootfs/usr/local/bin/entrypoint.sh; shfmt -d -i 2 -ci tests/*.sh docker/rootfs/usr/local/bin/entrypoint.sh; cargo llvm-cov --workspace --all-features --lcov --output-path "$$COVDIR/coverage.lcov"; awk -F: '\''$$1 == "LF" { total += $$2 } $$1 == "LH" { hit += $$2 } END { if (total == 0) { print "Coverage report has no line data"; exit 1 } percentage = 100 * hit / total; printf "Line coverage: %.2f%% (minimum $(COVERAGE_MINIMUM)%%)\n", percentage; if (percentage < $(COVERAGE_MINIMUM)) exit 1 }'\'' "$$COVDIR/coverage.lcov"'
	$(PWD)/tests/run_tests.sh

clean:
	@if [ -d "$(BINDIR)" ]; then rm -r -- "$(BINDIR)"; fi
	@if [ -d "$(RELDIR)" ]; then rm -r -- "$(RELDIR)"; fi
