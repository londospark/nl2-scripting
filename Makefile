.PHONY: build test bench vsix stubjar api fmt

build:
	cargo build --release -p nlvm-lsp

test:
	cargo test -p nlvm-lsp
	node tests/lsp-smoke.mjs
	node tests/lsp-deep.mjs
	node tests/lsp-nav.mjs
	node tests/lsp-types.mjs
	node tests/lsp-settings.mjs
	node tests/lsp-watch.mjs
	node tests/lsp-large.mjs
	node tests/lsp-minimal.mjs

bench:
	node tests/bench.mjs

vsix:
	npm run package

stubjar:
	python3 tools/make_stub_jar.py

api:
	python3 tools/scrape_api.py

fmt:
	cargo fmt
