.DEFAULT_GOAL := build

VERSION := 0.4.3

.PHONY: run
run:
	@cargo run --locked --quiet -p michelle-tools -- dev

.PHONY: build
build:
	@sh scripts/build-local.sh

.PHONY: release
release:
	@bash scripts/release.sh --local --self-signed

.PHONY: lint
lint:
	@cargo fmt --all -- --check
	@cargo clippy --locked --workspace --all-targets --all-features -- -D warnings

.PHONY: test
test:
	@cargo test --locked --workspace --all-targets --all-features

.PHONY: publish
publish:
	@sed -E 's/^version = "[^"]+"/version = "${VERSION}"/' Cargo.toml > Cargo.toml.tmp
	@mv Cargo.toml.tmp Cargo.toml
	@cargo update -p michelle
	@git add Makefile Cargo.toml Cargo.lock
	@git commit -m "chore: release ${VERSION} 🔥"
	@git tag "v${VERSION}"
	@git-cliff --offline -o CHANGELOG.md
	@git tag -d "v${VERSION}"
	@git add CHANGELOG.md
	@git commit --amend --no-edit
	@git tag -a "v${VERSION}" -m "release v${VERSION}"
	@git push
	@git push --tags
