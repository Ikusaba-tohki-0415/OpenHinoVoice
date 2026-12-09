#!/bin/bash
# Mac 版を動かす前提を確かめ、1 行 1 項目で OK か NG と直し方を出す。NG が 1 つでもあれば終了コードは 1。
# 確かめるだけで、何も入れず、設定も変えない。
set -uo pipefail

SPEECH_VERSION=0.15.0
SPEECH_MODEL=haas-ja-v1.0
SPEECH_MODEL_TYPE=q4_k
# ADR 0003 は本家のファイルへの変更を 260〜340 行と見込む。見込みの上端を 1 割ほど超えたら、作りを見直す合図とする
UPSTREAM_DIFF_LIMIT=380

role=${1:-}
case $role in
	build | use) ;;
	*)
		echo "使い方: make doctor ROLE=build（ビルド機）または ROLE=use（利用機）" >&2
		exit 2
		;;
esac

failed=0

ok() {
	printf 'OK  %s: %s\n' "$1" "$2"
}

ng() {
	printf 'NG  %s: %s。直し方: %s\n' "$1" "$2" "$3"
	failed=1
}

# src/config_macos.rs の find_speech_exe と同じ順に探す
find_speech() {
	local newest
	newest=$(
		for exe in "$HOME"/.local/share/speech.cpp/*/speech; do
			[[ -f $exe ]] && printf '%s\t%s\n' "$(basename "$(dirname "$exe")")" "$exe"
		done | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1 | cut -f 2
	)
	if [[ -n $newest ]]; then
		echo "$newest"
	else
		echo "$HOME/.local/bin/speech"
	fi
}

install_speech="curl -fsSL https://raw.githubusercontent.com/nyosegawa/speech.cpp/main/install.sh | sh -s -- --version $SPEECH_VERSION --no-modify-path"

check_speech() {
	local version
	if [[ ! -x $speech ]]; then
		ng "speech.cpp の版" "$speech がない" "$install_speech"
		return
	fi
	version=$("$speech" --version 2>/dev/null | awk 'NR == 1 { sub(/,$/, "", $2); print $2 }')
	if [[ $version == "$SPEECH_VERSION" ]]; then
		ok "speech.cpp の版" "${version}（${speech}）"
	else
		ng "speech.cpp の版" "$speech の版が ${version:-不明} で、$SPEECH_VERSION ではない" \
			"$install_speech を流し、~/.local/share/speech.cpp からほかの版を消す"
	fi
}

check_model() {
	local name="$SPEECH_MODEL:$SPEECH_MODEL_TYPE" catalog
	if [[ ! -x $speech ]]; then
		ng "モデル" "speech.cpp がないため確かめられない" "先に speech.cpp を入れる"
		return
	fi
	if ! command -v jq >/dev/null; then
		ng "モデル" "jq がないため確かめられない" "macOS 15 より前なら jq を入れる"
		return
	fi
	if ! catalog=$("$speech" models --json 2>/dev/null); then
		ng "モデル" "speech models --json が失敗した" "$speech models --json を手で流し、エラーを読む"
		return
	fi
	if jq -e --arg name "$SPEECH_MODEL" --arg type "$SPEECH_MODEL_TYPE" \
		'any(.models[] | select(.name == $name) | .files[]; .type == $type and .fetched)' \
		<<<"$catalog" >/dev/null; then
		ok "モデル" "$name"
	else
		ng "モデル" "$name を取っていない" "$speech pull $name"
	fi
}

check_typeless() {
	if pgrep -x Typeless >/dev/null; then
		ng "Typeless" "動いていて、Fn を先に受け取る" "Mac 版を試す間は Typeless を終了する"
	else
		ok "Typeless" "動いていない"
	fi
}

check_kyoko() {
	local dir
	dir=$(mktemp -d)
	if say -v Kyoko -o "$dir/kyoko.aiff" テスト 2>/dev/null && [[ -s $dir/kyoko.aiff ]]; then
		ok "say の声" "Kyoko で読み上げを書き出せる"
	else
		ng "say の声" "Kyoko で読み上げを書き出せない" "システム設定の「読み上げコンテンツ」で、システムの声に Kyoko を足す"
	fi
	rm -rf "$dir"
}

# 本家にもあるファイルへの変更行数。Cargo.lock は取り込みのたびに作り直せるので数えない
check_upstream_diff() {
	local repo base lines
	repo=$(cd "$(dirname "$0")/../.." && pwd)
	if ! base=$(git -C "$repo" merge-base origin/main HEAD 2>/dev/null); then
		ng "本家との差分" "origin/main がない" "git fetch origin main"
		return
	fi
	lines=$(
		git -C "$repo" diff --numstat --no-renames "$base" HEAD |
			while IFS=$'\t' read -r added removed path; do
				[[ $path == Cargo.lock ]] && continue
				git -C "$repo" cat-file -e "$base:$path" 2>/dev/null || continue
				[[ $added == - ]] && added=0 removed=0
				echo $((added + removed))
			done | awk '{ sum += $1 } END { print sum + 0 }'
	)
	if ((lines <= UPSTREAM_DIFF_LIMIT)); then
		ok "本家との差分" "本家のファイルを $lines 行変えている（上限 $UPSTREAM_DIFF_LIMIT 行）"
	else
		ng "本家との差分" "本家のファイルを $lines 行変えていて、上限 $UPSTREAM_DIFF_LIMIT 行を超える" \
			"Mac 用のコードを新しいファイルに移すか、ADR 0003 の見込みを直す"
	fi
}

speech=$(find_speech)
check_speech
check_model
check_typeless
if [[ $role == build ]]; then
	check_kyoko
	check_upstream_diff
fi

exit "$failed"
