# X-wing developer entry points.
SHELL := /bin/bash
WHEEL_VENV ?= .venv-wheel

.PHONY: fmt build frontend test lint wheel install-smoke clean

fmt:
	cargo fmt --all

# The server embeds the committed frontend bundle at compile time.
build:
	cargo build --release --features ldap

frontend: scripts/node_modules frontend/node_modules
	npm --prefix scripts run build

scripts/node_modules: scripts/package-lock.json
	npm ci --prefix scripts

frontend/node_modules: frontend/package-lock.json
	npm ci --prefix frontend

test: scripts/node_modules frontend/node_modules
	cargo test --release --features ldap
	npm --prefix scripts test
	python3 -m unittest scripts/test_verify_release_wheels.py

lint: scripts/node_modules frontend/node_modules
	cargo fmt --all -- --check
	RUSTFLAGS="-D warnings" cargo clippy --all-targets -- -D warnings
	RUSTFLAGS="-D warnings" cargo clippy --all-targets --features ldap -- -D warnings
	npm --prefix scripts run lint
	npm --prefix scripts run typecheck

# Build the deployable platform wheel. LDAP is compiled in through pyproject.
wheel: frontend $(WHEEL_VENV)/bin/maturin
	$(WHEEL_VENV)/bin/maturin build --release -o dist

$(WHEEL_VENV)/bin/maturin:
	python3 -m venv $(WHEEL_VENV)
	$(WHEEL_VENV)/bin/pip install --disable-pip-version-check "maturin>=1.14,<2"

# Install the wheel in a throwaway venv and exercise the real binary, including
# the LDAP login redirect.
install-smoke: wheel
	node scripts/smoke-wheel.mjs dist
	node scripts/smoke-wheel.mjs dist --ldap

clean:
	cargo clean
	rm -rf dist coverage
