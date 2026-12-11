#!/bin/bash
# make app が作った .app を zip にし、tailcat の読み取り専用のファイル配信で利用機へ出す（ビルド機で流す）。
# 配信は launchd に預けて裏で動かし続ける。もう動いていれば、zip だけを入れ替えてそのまま使う。
# --stop で配信を止める。
# 保存した鍵で配信するので、止めて起こし直してもアドレスは変わらない。
# アドレスは秘密なので、リポジトリ、PR、チャットには貼らない。
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
app=${OHV_APP:-$root/target/OpenHinoVoice.app}
state=${OHV_SERVE_DIR:-$HOME/ohv-serve-app}
key=${OHV_SERVE_KEY:-$HOME/Library/Application Support/tailcat/keys/openhinovoice.private.json}
files=$state/files
pidfile=$state/server.pid
address=$state/address
log=$state/server.log
plist=$state/launchd.plist
# 配信のディレクトリごとに別の名前にし、make test-fetch の一時の配信が本物の配信を止めないようにする
label=io.github.ikusaba-tohki-0415.openhinovoice.serve-app.$(printf '%s' "$state" | shasum -a 256 | cut -c1-12)
domain=gui/$(id -u)
# 鍵を読み、中継先を選んで待ち受けるまでの時間。ふだんは数秒で済む
START_DEADLINE=30

if [[ ${1:-} == --stop ]]; then
	launchctl bootout "$domain/$label" 2>/dev/null || true
	exit 0
fi

if ! tailcat=$(cd "$root" && mise which tailcat 2>/dev/null); then
	echo "tailcat がありません。リポジトリで mise install を流してください" >&2
	exit 1
fi
if [[ $(basename "$app") != OpenHinoVoice.app || ! -d $app ]]; then
	echo "${app} がありません。先に make app を流してください" >&2
	exit 1
fi
codesign --verify --strict "$app"

umask 077
mkdir -p "$files"

pack=$(mktemp -d "$state/.pack.XXXXXX")
trap 'rm -rf "$pack"' EXIT
ditto -c -k --keepParent "$app" "$pack/OpenHinoVoice.zip"
(cd "$pack" && shasum -a 256 OpenHinoVoice.zip >OpenHinoVoice.zip.sha256)
codesign -d -r- "$app" 2>&1 | grep -E '^(# )?designated' >"$pack/requirement.txt"
# 利用機は zip と sha256 が合うときだけ受け取るので、入れ替えの途中に取られても壊れた .app は入らない
for name in requirement.txt OpenHinoVoice.zip OpenHinoVoice.zip.sha256; do
	mv -f "$pack/$name" "$files/$name"
done
echo "$(cut -c1-12 "$files/OpenHinoVoice.zip.sha256") の zip を ${files} に置きました"

serving() {
	local pid
	pid=$(cat "$pidfile" 2>/dev/null) || return 1
	[[ $(ps -o command= -p "$pid" 2>/dev/null) == "$tailcat serve "*"--files $files files" ]]
}

if serving; then
	echo "配信はもう動いています（PID $(cat "$pidfile")）。アドレスは ${address} にあります"
	exit 0
fi

if [[ ! -f $key ]]; then
	mkdir -p "$(dirname "$key")"
	if ! out=$("$tailcat" genkey --key="$key" --fixed-region 2>&1); then
		echo "$out" >&2
		exit 1
	fi
fi
# このスクリプトの子として起こすと、呼んだ側（エージェントの実行環境など）が終わるときに
# 子孫のプロセスとしてまとめて止められることがある。launchd に起こさせ、呼んだ側から切り離す。
# KeepAlive は付けないので、kill で止めれば止まったままになる。
rm -f "$address" "$pidfile" "$plist"
plutil -create xml1 "$plist"
plutil -insert Label -string "$label" "$plist"
plutil -insert RunAtLoad -bool true "$plist"
plutil -insert StandardOutPath -string "$log" "$plist"
plutil -insert StandardErrorPath -string "$log" "$plist"
plutil -insert ProgramArguments -array "$plist"
# sh は自分の PID を書いてから tailcat に置き換わるので、server.pid は tailcat の PID になる
for arg in /bin/sh -c 'echo $$ >"$0" && TAILCAT_ADDR_FILE=$1 && export TAILCAT_ADDR_FILE && shift && exec "$@"' \
	"$pidfile" "$address" "$tailcat" serve --key="$key" --files "$files" files; do
	plutil -insert ProgramArguments -string "$arg" -append "$plist"
done
launchctl bootout "$domain/$label" 2>/dev/null || true
if ! out=$(launchctl bootstrap "$domain" "$plist" 2>&1); then
	echo "launchd に配信を預けられませんでした（${domain}）: ${out}" >&2
	exit 1
fi

deadline=$((SECONDS + START_DEADLINE))
until [[ -s $address ]] && serving; do
	# server.pid を書いたプロセスが消えていれば、tailcat が起きてすぐ終わっている
	if { [[ -s $pidfile ]] && ! kill -0 "$(cat "$pidfile")" 2>/dev/null; } || ((SECONDS >= deadline)); then
		echo "配信が始まりませんでした。${log} を読んでください" >&2
		exit 1
	fi
	sleep 0.1
done

cat <<EOF
配信を始めました（PID $(cat "$pidfile")）。利用機にアドレスをまだ置いていなければ、利用機で次を流してください。
アドレスは秘密です。ほかの場所には貼らないでください。

  mkdir -p ~/.config/openhinovoice && (umask 077 && printf '%s\n' '$(cat "$address")' >~/.config/openhinovoice/mini-tailcat-address)

止めるときは scripts/mac/serve-app.sh --stop を流します。
EOF
