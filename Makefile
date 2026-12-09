CARGO := mise exec -- cargo

.PHONY: test

# macOS でコンパイルできるモジュールの単体テスト。移植が進むと対象が増える
test:
	$(CARGO) test --lib
