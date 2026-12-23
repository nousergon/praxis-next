.PHONY: check fix

check:
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings
	cargo test --locked --quiet

fix:
	cargo fmt
	cargo clippy --fix --all-targets --allow-dirty
