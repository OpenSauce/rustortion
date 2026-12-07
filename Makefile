.PHONY: all lint clippy test check fmt bench cover changelog plugin plugin-install \
	install-desktop uninstall-desktop

all: lint clippy test

lint: fmt clippy

fmt:
	cargo fmt --all -- --check

clippy:
	cargo clippy --workspace --all-targets --all-features -- \
		-D warnings \
		-D clippy::all \
		-D clippy::pedantic \
		-D clippy::nursery

test:
	cargo test --workspace --all-targets --all-features

bench:
	cargo bench --workspace

cover:
	cargo tarpaulin --workspace

plugin:
	cargo xtask bundle rustortion-plugin --release

plugin-install:
	mkdir -p ~/.clap ~/.vst3
	cp target/bundled/Rustortion.clap ~/.clap/
	cp -r target/bundled/Rustortion.vst3 ~/.vst3/

# Desktop entry + hicolor icons into $XDG_DATA_HOME (default ~/.local/share), so the
# Wayland taskbar shows the app icon. Run from the repo: presets are CWD-relative.
RELEASE_BIN := $(or $(CARGO_TARGET_DIR),target)/release/rustortion

install-desktop:
	cargo build --release
	$(RELEASE_BIN) --install-desktop

uninstall-desktop:
	@test -x $(RELEASE_BIN) || \
		{ echo "$(RELEASE_BIN) not found: run cargo build --release first" >&2; exit 1; }
	$(RELEASE_BIN) --uninstall-desktop

# TAG is required: without --tag, git-cliff files the commits you are about to
# release under "[unreleased]" instead of the version being cut.
#   make changelog TAG=v0.3.0
changelog:
ifndef TAG
	$(error TAG is required, e.g. `make changelog TAG=v0.3.0`)
endif
	git-cliff --tag $(TAG) -o CHANGELOG.md
