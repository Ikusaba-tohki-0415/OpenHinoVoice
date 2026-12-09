CARGO := mise exec -- cargo
E2E_PROBES := mac_hook_probe mac_paste_probe

.PHONY: test e2e

PIPELINE_WAV := target/mac-fixture/pipeline.wav

# macOS でコンパイルできるモジュールの単体テストのあと、WAV を認識させて整形の偽のサーバーへ通す。
# speech.cpp と認識モデルが要る（docs/mac-port.md の 3 章）
test: $(PIPELINE_WAV)
	$(CARGO) test --lib
	$(CARGO) run --example mac_pipeline -- $(PIPELINE_WAV)

$(PIPELINE_WAV): scripts/mac/make-fixture-wav.sh
	scripts/mac/make-fixture-wav.sh $@

# 合成した Fn・Enter・Esc の横取りと、TextEdit への貼り付けを通して照合する。
# 実行したターミナルにアクセシビリティの権限が要る。走っている間はキーボードとマウスに触らない
e2e:
	@if pgrep -x Typeless >/dev/null; then \
		echo "Typeless が Fn を先に受け取るため、止めてから実行してください" >&2; exit 1; \
	fi
	$(CARGO) build $(addprefix --example ,$(E2E_PROBES))
	@for probe in $(E2E_PROBES); do target/debug/examples/$$probe || exit $$?; done
