SHELL := /usr/bin/env bash
CARGO ?= cargo

.PHONY: all build dist test fmt fmt-check clippy lint clean install

all: build

build:
	$(CARGO) build --release

dist:
	./scripts/build.sh

test:
	$(CARGO) test --all

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all -- --check

clippy:
	$(CARGO) clippy --all-targets -- -D warnings

lint: fmt-check clippy

clean:
	$(CARGO) clean
	rm -rf dist

install: build
	install -Dm755 target/release/rust-bench "$${DESTDIR}$${PREFIX:-/usr/local}/bin/rust-bench"
