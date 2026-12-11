#!/bin/bash
# release ビルドを target/OpenHinoVoice.app に包み、ビルド機の自己署名の証明書で署名する（ADR 0004）。
# 署名の要件が証明書で決まる（cdhash ではない）ことまで確かめ、通ったときだけ前の .app と置き換える。
set -euo pipefail

cargo=${CARGO:-mise exec -- cargo}
root=$(cd "$(dirname "$0")/../.." && pwd)
app="$root/target/OpenHinoVoice.app"

# P2 の make doctor が mac に入ったら、この確認を doctor にも移す
# 長いビルドの前に、署名できることを確かめておく
"$root/scripts/mac/create-signing-cert.sh" --check >/dev/null

plutil -lint "$root/macos/Info.plist"

$cargo build --release --bin openhinovoice
pkgid=$($cargo pkgid)
version=${pkgid##*[#@]}

stage=$(mktemp -d "$root/target/.make-app.XXXXXX")
trap 'rm -rf "$stage"' EXIT
bundle="$stage/OpenHinoVoice.app"
mkdir -p "$bundle/Contents/MacOS"
cp "$root/target/release/openhinovoice" "$bundle/Contents/MacOS/openhinovoice"
cp "$root/macos/Info.plist" "$bundle/Contents/Info.plist"
plutil -insert CFBundleShortVersionString -string "$version" "$bundle/Contents/Info.plist"
plutil -insert CFBundleVersion -string "$version" "$bundle/Contents/Info.plist"

# Hardened Runtime は使わない（ADR 0004）。自己署名なのでタイムスタンプも付けない
"$root/scripts/mac/create-signing-cert.sh" --sign "$bundle"
codesign --verify --strict --verbose=2 "$bundle"
requirement=$(codesign -d -r- "$bundle" 2>&1)
if [[ $requirement != *'certificate leaf = H"'* ]]; then
	printf '署名の要件に証明書が入っていません。ビルドし直すと権限が外れます:\n%s\n' "$requirement" >&2
	exit 1
fi

rm -rf "$app"
mv "$bundle" "$app"
echo "${app} を作りました（版 ${version}）"
printf '%s\n' "$requirement" | grep '^designated'
