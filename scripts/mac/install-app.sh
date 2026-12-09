#!/bin/bash
# 確かめ済みの .app を OHV_INSTALL_DIR（既定は ~/Applications）の OpenHinoVoice.app と入れ替え、起動し直す。
# fetch-from-mini.sh が署名を確かめたあとに呼ぶ。渡した .app は移動するので、元の場所には残らない。
# 動いているアプリは SIGTERM で終わらせ、ロックが外れるのを待ってから入れ替える。
# 途中で失敗したら古い .app を元の場所に戻し、止めていたなら起動し直す。
set -euo pipefail

new=${1:?使い方: install-app.sh <OpenHinoVoice.app>}
install_dir=${OHV_INSTALL_DIR:-$HOME/Applications}
mkdir -p "$install_dir"
# 起動したプロセスの実行ファイルの場所は、シンボリックリンクをたどった先で見える
install_dir=$(cd "$install_dir" && pwd -P)
# src/lock_macos.rs が flock するファイル。これを持っているのが動いているアプリ
lock=${OHV_SINGLETON_LOCK:-$HOME/Library/Application Support/OpenHinoVoice/OpenHinoVoice.Singleton.lock}
dest=$install_dir/OpenHinoVoice.app
# 終わるときは HUD を消して speech.cpp を止める。起動はロックを取るだけなので速い
QUIT_DEADLINE=15
LAUNCH_DEADLINE=15

fail() {
	echo "$1" >&2
	exit 1
}

holders() {
	lsof -t -- "$lock" 2>/dev/null || true
}

wait_until() {
	local deadline=$((SECONDS + $1))
	shift
	until "$@"; do
		((SECONDS < deadline)) || return 1
		sleep 0.1
	done
}

[[ -d $new/Contents ]] || fail "${new} は .app ではありません"
stopped=()
old=$(mktemp -d "$install_dir/.OpenHinoVoice.old.XXXXXX")
swapped=
cleanup() {
	if [[ -z $swapped && -d $old/OpenHinoVoice.app && ! -e $dest ]]; then
		mv "$old/OpenHinoVoice.app" "$dest"
	fi
	if ((${#stopped[@]})) && [[ -z $swapped && -d $dest ]]; then
		open "$dest" || true
	fi
	rm -rf "$old"
}
trap cleanup EXIT

all_stopped() {
	local pid
	for pid in "${stopped[@]}"; do
		kill -0 "$pid" 2>/dev/null && return 1
	done
	[[ -z $(holders) ]]
}

read -r -a stopped <<<"$(holders | tr '\n' ' ')"
if ((${#stopped[@]})); then
	kill -TERM "${stopped[@]}" 2>/dev/null || true
	wait_until "$QUIT_DEADLINE" all_stopped ||
		fail "動いているアプリ（PID ${stopped[*]}）が ${QUIT_DEADLINE} 秒たっても終わりません。何も入れ替えていません"
fi

if [[ -d $dest ]]; then
	mv "$dest" "$old/OpenHinoVoice.app"
fi
mv "$new" "$dest"
swapped=1

open "$dest"
launched() {
	local pid
	for pid in $(holders); do
		[[ $(ps -o command= -p "$pid" 2>/dev/null) == "$dest/Contents/MacOS/"* ]] && return 0
	done
	return 1
}
wait_until "$LAUNCH_DEADLINE" launched ||
	fail "${dest} を開きましたが、${LAUNCH_DEADLINE} 秒たっても常駐しません"
echo "${dest} を入れ替えて起動しました"
