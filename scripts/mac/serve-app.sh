#!/bin/bash
# make app が作った .app を zip にし、tailcat の読み取り専用のファイル配信で利用機へ出す（ビルド機で流す）。
# 配信は裏で動き続ける。もう動いていれば、zip だけを入れ替えてそのまま使う。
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
# 鍵を読み、中継先を選んで待ち受けるまでの時間。ふだんは数秒で済む
START_DEADLINE=30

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
rm -f "$address"
TAILCAT_ADDR_FILE=$address nohup "$tailcat" serve --key="$key" --files "$files" files \
	>>"$log" 2>&1 </dev/null &
echo $! >"$pidfile"

deadline=$((SECONDS + START_DEADLINE))
until [[ -s $address ]]; do
	if ! serving || ((SECONDS >= deadline)); then
		echo "配信が始まりませんでした。${log} を読んでください" >&2
		exit 1
	fi
	sleep 0.1
done

cat <<EOF
配信を始めました（PID $(cat "$pidfile")）。利用機にアドレスをまだ置いていなければ、利用機で次を流してください。
アドレスは秘密です。ほかの場所には貼らないでください。

  mkdir -p ~/.config/openhinovoice && (umask 077 && printf '%s\n' '$(cat "$address")' >~/.config/openhinovoice/mini-tailcat-address)

止めるときは kill $(cat "$pidfile") を流します。
EOF
