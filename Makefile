CARGO := mise exec -- cargo
E2E_PROBES := mac_hook_probe mac_paste_probe

.PHONY: test e2e

# macOS でコンパイルできるモジュールの単体テスト。移植が進むと対象が増える
test:
	$(CARGO) test --lib

# 合成した Fn・Enter・Esc の横取りと、TextEdit への貼り付けを通して照合する。
# 実行したターミナルにアクセシビリティの権限が要る。走っている間はキーボードとマウスに触らない
e2e:
	@if pgrep -x Typeless >/dev/null; then \
		echo "Typeless が Fn を先に受け取るため、止めてから実行してください" >&2; exit 1; \
	fi
	$(CARGO) build $(addprefix --example ,$(E2E_PROBES))
	@for probe in $(E2E_PROBES); do target/debug/examples/$$probe || exit $$?; done

# 動かす前提を確かめる。どちらの Mac かを ROLE=build（ビルド機）か ROLE=use（利用機）で渡す
.PHONY: doctor
doctor:
	@scripts/mac/doctor.sh $(ROLE)
