CARGO := mise exec -- cargo
E2E_PROBES := mac_hook_probe mac_paste_probe
# 転送の時間と設定画面の起動の時間を配る .app と同じ最適化で測るため、release でビルドする
E2E_RELEASE_PROBES := mac_hud_probe mac_settings_probe
# 本物の常駐アプリを動かす通しテスト。録音に WAV の音を渡す口（mac-e2e の機能）を付けてビルドする
E2E_CORE_PROBE := mac_core_probe
# mac_core_probe が常駐アイコンのメニューを、常駐アプリとは別のプロセスから押すための手伝い
E2E_HELPERS := mac_status_menu

.PHONY: test e2e

PIPELINE_WAV := target/mac-fixture/pipeline.wav

# macOS でコンパイルできるモジュールの単体テストのあと、WAV を認識させて整形の偽のサーバーへ通す。
# speech.cpp と認識モデルが要る（docs/mac-port.md の 3 章）
test: $(PIPELINE_WAV)
	$(CARGO) test --lib
	$(CARGO) test --test mac_single_instance
	$(CARGO) run --example mac_pipeline -- $(PIPELINE_WAV)

$(PIPELINE_WAV): scripts/mac/make-fixture-wav.sh
	scripts/mac/make-fixture-wav.sh $@

# 合成した Fn・Enter・Esc の横取り、TextEdit への貼り付け、TextEdit の上に出した HUD、設定画面の窓を確かめ、
# 最後に本物の常駐アプリで基本経路と常駐アイコンのメニュー（開いたままの Fn、「設定…」、「終了」と起動し直し）を通して照合する。speech.cpp と認識モデルが要る。
# 実行したターミナルにアクセシビリティの権限が要る。走っている間（約 5 分）はキーボードとマウスに触らない
e2e: $(PIPELINE_WAV)
	@if pgrep -x Typeless >/dev/null; then \
		echo "Typeless が Fn を先に受け取るため、止めてから実行してください" >&2; exit 1; \
	fi
	$(CARGO) build $(addprefix --example ,$(E2E_PROBES))
	$(CARGO) build --release --features mac-e2e --bin openhinovoice $(addprefix --example ,$(E2E_RELEASE_PROBES) $(E2E_CORE_PROBE) $(E2E_HELPERS))
	@for probe in $(E2E_PROBES); do target/debug/examples/$$probe || exit $$?; done
	@for probe in $(E2E_RELEASE_PROBES); do target/release/examples/$$probe || exit $$?; done
	target/release/examples/$(E2E_CORE_PROBE) $(PIPELINE_WAV)
