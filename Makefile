# All suites use disposable fixtures. Keep separate suites off each other's ports.
.NOTPARALLEL:
.PHONY: test test-full test-integration test-browser test-release audit bench bench-compare \
        python debug release browsers tailnet test-tailnet

PY = .venv/bin/python
BROWSERS ?= chromium webkit
BENCH_DIR ?= target/bench
SUITE ?= chat

test: python
	cargo fmt --all -- --check
	cargo clippy --locked --all-targets -- -D warnings
	cargo test --locked --all-targets
	$(PY) -m unittest discover -s docs/ZATO/tests
	$(PY) -m unittest discover -s tests/load
	$(PY) tests/parity.py
	$(PY) tests/i18n.py

test-full: test test-integration test-browser audit test-release

python:
	uv sync --locked --group test --python 3.11
	$(PY) -c 'import sys; sys.exit(0 if __debug__ else "Tests require assertions")'

debug:
	cargo build --locked

release:
	cargo build --locked --release

tailnet:
	mkdir -p target/release
	cd extensions/tailnet && CGO_ENABLED=0 go build -mod=readonly -tags ts_omit_logtail -trimpath -ldflags="-s -w" -o ../../target/release/zato-tailnet .

test-tailnet: python debug
	cd extensions/tailnet && go test -mod=readonly -tags ts_omit_logtail ./...
	$(PY) tests/tailnet.py

test-integration: python debug
	$(PY) tests/admin_contract.py
	$(PY) tests/core.py --sdk --slow
	$(PY) tests/inference.py --long
	$(PY) tests/provider_errors.py --sdk
	$(PY) tests/realtime.py
	$(PY) tests/realtime.py --upgrade
	@set -e; for suite in activation agent_docs analytics audio_inference auth_upload \
	    balancing buffers chat_agents chat_media connect decisions direct discovery \
	    forecast guest_limits image_app images job_credentials jobs limits logging_options \
	    media media_keepalive music_app nodes operator_session optional_media peers pilot \
	    pricing probe_pool publication qualified_models quickstart restore_private serve_lock sharing \
	    shutdown speech stages tailnet telemetry tenants text transport upgrade; do \
	    echo "== $$suite =="; $(PY) tests/$$suite.py; done
	@if [ "$$(uname -s)" = Linux ]; then $(PY) tests/backup_crash.py; fi

browsers:
	npm ci --ignore-scripts --no-audit --no-fund
	npm run browsers

test-browser: python debug browsers
	@set -e; for browser in $(BROWSERS); do \
	    for mode in default first review telemetry peers layout map pricing network; do \
	        echo "== $$browser / $$mode =="; \
	        set --; if [ "$$mode" != default ]; then set -- "--$$mode"; fi; \
	        $(PY) tests/forms.py --browser "$$browser" "$$@"; \
	    done; \
	    $(PY) tests/app_forms.py --browser "$$browser"; done

audit:
	cargo audit
	cargo deny --locked check

test-release: python release
	sh scripts/package-linux.sh
	sh scripts/test-release.sh

ifeq ($(SUITE),profiles)
bench: debug
endif

bench: python release
	ZATO_BENCH_DIR="$(BENCH_DIR)" $(PY) tests/load/$(SUITE).py

bench-compare: python
	@test -n "$(BASELINE)" || { echo "Set BASELINE to a previous run directory"; exit 1; }
	$(PY) tests/load/results.py "$(BASELINE)/$(SUITE).json" "$(BENCH_DIR)/$(SUITE).json" \
	    $(if $(BUDGET_PERCENT),--budget-percent "$(BUDGET_PERCENT)")
