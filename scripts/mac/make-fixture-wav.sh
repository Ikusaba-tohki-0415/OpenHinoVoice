#!/bin/sh
# 「認識→整形」の通しテストで認識させる WAV を、決まった日本語の文から作る。WAV はリポジトリに入れない。
# 使い方: scripts/mac/make-fixture-wav.sh <出力する .wav>
# 同じ名前の .txt に、読ませた文（認識の正解）を書く。
set -eu

out=${1:?出力する .wav の場所を指定してください}
text='今日は朝から雨が降っていたので、駅まで歩くのをやめて、バスに乗って会社へ向かいました。'

if ! say -v '?' | grep -q '^Kyoko '; then
    cat >&2 <<'EOF'
声 Kyoko が入っていません。次の手順で入れてから、もう一度実行してください。
  システム設定 → アクセシビリティ → 読み上げコンテンツ → システムの声 → 声を管理 → 日本語 → Kyoko
EOF
    exit 1
fi

mkdir -p "$(dirname "$out")"
say -v Kyoko --file-format=WAVE --data-format=LEI16@16000 -o "$out" "$text"
printf '%s\n' "$text" >"${out%.wav}.txt"
