#!/bin/bash
# make test-fetch の中身（ビルド機で流す）。一時ディレクトリに make serve-app と同じ配信を立て、
# fetch-from-mini.sh をインストール先も一時ディレクトリにして流す。~/Applications と本物の配信には触らない。
# 入れ替える .app は、ロックを持ち SIGTERM で終わるだけの偽物。--doctor だけは本物を ad hoc 署名して確かめる。
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
export OHV_SERVE_DIR=$tmp/serve
export OHV_SERVE_KEY=$tmp/tailcat-key.private.json
export OHV_INSTALL_DIR=$tmp/apps
export OHV_SINGLETON_LOCK=$tmp/singleton.lock
export OHV_MINI_ADDRESS_FILE=$tmp/mini-address
installed=$OHV_INSTALL_DIR/OpenHinoVoice.app
failed=0
skipped=0

holders() {
	lsof -t -- "$OHV_SINGLETON_LOCK" 2>/dev/null || true
}

cleanup() {
	local pid
	"$root/scripts/mac/serve-app.sh" --stop
	for pid in $(holders); do
		kill "$pid" 2>/dev/null
	done
	rm -rf "$tmp"
}
trap cleanup EXIT

pass() { echo "OK    $1"; }
ng() {
	echo "NG    $1"
	failed=1
}

die() {
	echo "$1" >&2
	exit 1
}

wait_for() {
	local deadline=$((SECONDS + 15))
	until "$@"; do
		((SECONDS < deadline)) || return 1
		sleep 0.1
	done
}

cat >"$tmp/fake.c" <<'EOF'
#include <fcntl.h>
#include <signal.h>
#include <sys/file.h>
#include <unistd.h>
static void quit(int signal) { (void)signal; _exit(0); }
int main(void) {
	int fd = open(LOCK, O_RDWR | O_CREAT, 0600);
	if (fd < 0 || flock(fd, LOCK_EX | LOCK_NB) != 0) return 0;
	signal(SIGTERM, quit);
	for (;;) pause();
}
EOF
cc -O2 -DLOCK="\"$OHV_SINGLETON_LOCK\"" -o "$tmp/fake" "$tmp/fake.c"

# make_bundle <置き場所> <cert か -> <印>。cert ならビルド機の証明書、- なら ad hoc で署名する。
# 印は Resources に入れるので、署名に含まれる
make_bundle() {
	local bundle=$1/OpenHinoVoice.app
	mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
	cp "$root/macos/Info.plist" "$bundle/Contents/Info.plist"
	cp "$tmp/fake" "$bundle/Contents/MacOS/openhinovoice"
	echo "$3" >"$bundle/Contents/Resources/marker"
	if [[ $2 == cert ]]; then
		"$root/scripts/mac/create-signing-cert.sh" --sign "$bundle" 2>/dev/null
	else
		codesign --force --sign "$2" --timestamp=none "$bundle" 2>/dev/null
	fi
}

# 配信中のディレクトリに、serve-app.sh を通さずに置く（serve-app.sh が断る、壊れたものを置くため）
publish_raw() {
	local files=$OHV_SERVE_DIR/files
	rm -f "$files/OpenHinoVoice.zip"
	ditto -c -k --keepParent "$1/OpenHinoVoice.app" "$files/OpenHinoVoice.zip"
	(cd "$files" && shasum -a 256 OpenHinoVoice.zip >OpenHinoVoice.zip.sha256)
	codesign -d -r- "$1/OpenHinoVoice.app" 2>&1 | grep -E '^(# )?designated' >"$files/requirement.txt" || true
}

# 入っている .app の中身、ロックを持っているプロセス、インストール先に残ったもの
end_state() {
	(cd "$installed" && find . -type f -print0 | sort -z | xargs -0 shasum -a 256 | shasum -a 256 | cut -c1-16)
	cat "$installed/Contents/Resources/marker"
	for pid in $(holders); do
		ps -o command= -p "$pid"
	done
	ls -A "$OHV_INSTALL_DIR"
}

# expect_rejected <名前> <出てほしいエラーの一部>
expect_rejected() {
	local before after
	before=$(end_state)
	if scripts/mac/fetch-from-mini.sh >"$tmp/out" 2>&1; then
		ng "$1: 受け取ってしまった"
		return
	fi
	after=$(end_state)
	if ! grep -qF -- "$2" "$tmp/out"; then
		ng "$1: 思ったエラーでない: $(cat "$tmp/out")"
	elif grep -qF -- "$(cat "$OHV_SERVE_DIR/address")" "$tmp/out"; then
		ng "$1: エラーにアドレスが出ている"
	elif [[ $before != "$after" ]]; then
		ng "$1: 断ったのに、入っている .app か動いているプロセスが変わった"
	else
		pass "$1: 断り、古い .app はそのまま動いている（$(tail -n 1 "$tmp/out" | cut -c 1-40)…）"
	fi
}

cd "$root"

# 古い .app を入れて起動しておく
mkdir -p "$OHV_INSTALL_DIR"
make_bundle "$OHV_INSTALL_DIR" - old
open "$installed"
lock_held() { [[ -n $(holders) ]]; }
wait_for lock_held || die "偽物のアプリが起動しません"

# 配信を立てる。2 回目は同じサーバーを使い続ける
make_bundle "$tmp/adhoc" - adhoc
# 呼んだ側の環境変数を印にする。配信が呼んだ側の子孫や環境を引き継ぐと、呼んだ側が終わるときに一緒に止められる
OHV_APP=$tmp/adhoc/OpenHinoVoice.app OHV_TEST_CALLER=$$ scripts/mac/serve-app.sh >"$tmp/serve-1.out"
first_pid=$(cat "$OHV_SERVE_DIR/server.pid")
if [[ $(ps -o ppid= -p "$first_pid" | tr -d ' ') == 1 ]] &&
	! ps -E -ww -o command= -p "$first_pid" | grep -qF "OHV_TEST_CALLER=$$"; then
	pass "serve-app: 配信は launchd が起こし、呼んだ側の環境を引き継がない"
else
	ng "serve-app: 配信が呼んだ側から切り離されていない"
fi
cp "$OHV_SERVE_DIR/address" "$OHV_MINI_ADDRESS_FILE"
chmod 600 "$OHV_MINI_ADDRESS_FILE"
OHV_APP=$tmp/adhoc/OpenHinoVoice.app scripts/mac/serve-app.sh >"$tmp/serve-2.out"
if [[ $(cat "$OHV_SERVE_DIR/server.pid") == "$first_pid" ]] && grep -q 'もう動いています' "$tmp/serve-2.out"; then
	pass "serve-app: 2 回目は同じ配信（PID ${first_pid}）を使い続ける"
else
	ng "serve-app: 2 回目に配信を立て直した"
fi

expect_rejected "ad hoc 署名" "ビルド機の証明書"

publish_raw "$tmp/adhoc"
echo "0000000000000000000000000000000000000000000000000000000000000000  OpenHinoVoice.zip" \
	>"$OHV_SERVE_DIR/files/OpenHinoVoice.zip.sha256"
expect_rejected "sha256 が合わない" "sha256 が合いません"

make_bundle "$tmp/tampered" - tampered
echo changed >"$tmp/tampered/OpenHinoVoice.app/Contents/Resources/marker"
publish_raw "$tmp/tampered"
expect_rejected "署名のあとで中身を変えた" "署名が中身と合いません"

chmod 644 "$OHV_MINI_ADDRESS_FILE"
expect_rejected "アドレスのファイルをほかの利用者が読める" "chmod 600"
chmod 600 "$OHV_MINI_ADDRESS_FILE"

# 入れ替えだけを、署名を問わない install-app.sh で確かめる。同じ中身を 2 回入れる
make_bundle "$tmp/v2" - v2
ditto "$tmp/v2" "$tmp/v2-copy-1"
ditto "$tmp/v2" "$tmp/v2-copy-2"
old_pid=$(holders)
states=()
for round in 1 2; do
	if scripts/mac/install-app.sh "$tmp/v2-copy-$round/OpenHinoVoice.app" >"$tmp/out" 2>&1; then
		states+=("$(end_state)")
	else
		ng "install-app（${round} 回目）: $(cat "$tmp/out")"
	fi
done
if ((${#states[@]} == 2)) && [[ ${states[0]} == "${states[1]}" ]] &&
	! kill -0 "$old_pid" 2>/dev/null &&
	[[ $(cat "$installed/Contents/Resources/marker") == v2 && $(holders | wc -l | tr -d ' ') == 1 ]] &&
	[[ $(ls -A "$OHV_INSTALL_DIR") == OpenHinoVoice.app ]]; then
	pass "install-app: 古いアプリを SIGTERM で止めて入れ替え、2 回流して 2 回とも同じ .app が 1 つだけ動いている"
elif ((${#states[@]} == 2)); then
	ng "install-app: 結果が思ったものでない: ${states[*]}"
fi

# 古い .app をよけて止めたあとで、新しい .app を動かせなかったとき
make_bundle "$tmp/stuck" - stuck
chmod 555 "$tmp/stuck"
before=$(end_state)
before_pid=$(holders)
relaunched() { [[ -n $(holders) && $(holders) != "$before_pid" ]]; }
if scripts/mac/install-app.sh "$tmp/stuck/OpenHinoVoice.app" >"$tmp/out" 2>&1; then
	ng "install-app で入れ替えに失敗する場合: 成功してしまった"
elif wait_for relaunched && [[ $(end_state) == "$before" ]]; then
	pass "install-app で入れ替えに失敗する場合: 古い .app を元の場所に戻し、起動し直す"
else
	ng "install-app で入れ替えに失敗する場合: 古い .app が戻っていないか、動いていない"
fi
chmod 755 "$tmp/stuck"

if scripts/mac/create-signing-cert.sh --check >/dev/null 2>&1; then
	make_bundle "$tmp/signed" cert signed
	OHV_APP=$tmp/signed/OpenHinoVoice.app scripts/mac/serve-app.sh >/dev/null
	states=()
	for round in 1 2; do
		if ! scripts/mac/fetch-from-mini.sh >"$tmp/out" 2>&1; then
			ng "証明書で署名した .app の入れ替え（${round} 回目）: $(cat "$tmp/out")"
			continue
		fi
		states+=("$(end_state)")
	done
	if ((${#states[@]} == 2)) && [[ ${states[0]} == "${states[1]}" ]] &&
		[[ $(cat "$installed/Contents/Resources/marker") == signed ]] &&
		[[ $(holders | wc -l | tr -d ' ') == 1 ]]; then
		pass "証明書で署名した .app の入れ替え: 2 回流して、2 回とも同じ .app が 1 つだけ動いている"
	elif ((${#states[@]} == 2)); then
		ng "証明書で署名した .app の入れ替え: 1 回目と 2 回目で結果が違う"
	fi
else
	echo "SKIP  証明書で署名した .app の入れ替え: 署名の証明書がまだ使えない（scripts/mac/create-signing-cert.sh --check）"
	skipped=1
fi

# --doctor は、ad hoc 署名した本物の実行ファイルを open で起こして確かめる。権限の値は問わない
mkdir -p "$tmp/doctor/OpenHinoVoice.app/Contents/MacOS"
cp macos/Info.plist "$tmp/doctor/OpenHinoVoice.app/Contents/Info.plist"
cp target/release/openhinovoice "$tmp/doctor/OpenHinoVoice.app/Contents/MacOS/openhinovoice"
codesign --force --sign - --timestamp=none "$tmp/doctor/OpenHinoVoice.app" 2>/dev/null
open -n "$tmp/doctor/OpenHinoVoice.app" --args --doctor "$tmp/doctor.json"
doctor_written() { [[ -s $tmp/doctor.json ]]; }
wait_for doctor_written || true
if jq -e --arg exe "$tmp/doctor/OpenHinoVoice.app/Contents/MacOS/openhinovoice" \
	'(.accessibility | type) == "boolean" and (.input_monitoring | type) == "boolean"
	and (.microphone | type) == "string" and (.executable | endswith($exe))' "$tmp/doctor.json" >/dev/null; then
	pass "--doctor: アプリとして起こすと JSON を書いて終わる（$(cat "$tmp/doctor.json" | jq -c 'del(.executable)')）"
else
	ng "--doctor: JSON が足りない: $(cat "$tmp/doctor.json" 2>/dev/null)"
fi

# 本物の権限はこのアプリに出していないので、doctor 全体は NG になる。行がそろっていることだけを見る
OHV_INSTALL_DIR=$tmp/doctor scripts/mac/doctor.sh use >"$tmp/doctor.out" || true
missing=
for row in 'NG  署名' 'アクセシビリティ: ' 'マイク: ' '--  入力監視: ' 'OK  ビルド機への接続'; do
	grep -qF -- "$row" "$tmp/doctor.out" || missing+="「${row}」"
done
if [[ -z $missing ]]; then
	pass "make doctor ROLE=use: ad hoc 署名を NG にし、権限と接続の行を出す"
else
	ng "make doctor ROLE=use: ${missing}の行がない"
fi
sed 's/^/        /' "$tmp/doctor.out"

((skipped == 0)) || echo "一部を飛ばしました。上の SKIP を読んでください"
((failed == 0))
