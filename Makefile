.PHONY: check fix

check:
	cargo fmt --all --check
	cargo clippy --locked --workspace --all-targets -- -D warnings
	cargo test --workspace --locked --quiet

fix:
	cargo fmt --all
	cargo clippy --fix --workspace --all-targets --allow-dirty
