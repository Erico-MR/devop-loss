CARGO ?= cargo
IMAGE ?= devop-loss:dev

.PHONY: fmt fmt-check lint test build release run check docker-build docker-run docker-smoke npm-test npm-pack

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all -- --check

lint:
	$(CARGO) clippy --workspace --all-targets --all-features -- -D warnings

test:
	$(CARGO) test --workspace --all-targets

build:
	$(CARGO) build --locked

release:
	$(CARGO) build --release --locked

run:
	$(CARGO) run --locked

check: fmt-check lint test

docker-build:
	docker build -t $(IMAGE) .

docker-run:
	docker run --rm -it --group-add "$${DOCKER_GID:-0}" -v /var/run/docker.sock:/var/run/docker.sock:ro $(IMAGE)

docker-smoke:
	docker run --rm $(IMAGE) version
	docker run --rm $(IMAGE) system --output table
	docker run --rm --group-add "$${DOCKER_GID:-0}" -v /var/run/docker.sock:/var/run/docker.sock:ro $(IMAGE) docker --output table

npm-test:
	node --test npm/test/platform.test.js npm/test/install.test.js npm/test/launcher.test.js

npm-pack:
	npm pack --dry-run
