#!/bin/bash
# ビルド機が make serve-app で出した .app を tailcat で取り、確かめてから入れ替えて起動し直す（利用機で流す）。
# sha256 と署名（ビルド機の証明書とバンドル ID）が合わなければ、何も変えずに失敗する。
# 同じ zip で何度流しても、最後の状態は同じになる。
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
address_file=${OHV_MINI_ADDRESS_FILE:-$HOME/.config/openhinovoice/mini-tailcat-address}
install_dir=${OHV_INSTALL_DIR:-$HOME/Applications}
dest=$install_dir/OpenHinoVoice.app
bundle_id=$(plutil -extract CFBundleIdentifier raw "$root/macos/Info.plist")

fail() {
	echo "$1" >&2
	exit 1
}

if ! tailcat=$(cd "$root" && mise which tailcat 2>/dev/null); then
	fail "tailcat がありません。リポジトリで mise install を流してください"
fi
if [[ ! -f $address_file ]]; then
	fail "${address_file} がありません。ビルド機で make serve-app を流し、出た手順でアドレスを置いてください"
fi
if [[ $(stat -f %Lp "$address_file") != 600 ]]; then
	fail "${address_file} がほかの利用者から読めます。chmod 600 ${address_file} を流してください"
fi
address=$(awk 'NF { print $1; exit }' "$address_file")
[[ -n $address ]] || fail "${address_file} が空です"

# 入れ替えを同じボリュームの中の mv で済ませるため、インストール先の中で受け取る
mkdir -p "$install_dir"
work=$(mktemp -d "$install_dir/.OpenHinoVoice.fetch.XXXXXX")
trap 'rm -rf "$work"' EXIT

for name in OpenHinoVoice.zip OpenHinoVoice.zip.sha256 requirement.txt; do
	"$tailcat" cp "$address:$name" "$work/$name" >/dev/null ||
		fail "ビルド機から ${name} を取れませんでした。ビルド機で make serve-app が動いているか確かめてください"
done

expected=$(awk '{ print $1; exit }' "$work/OpenHinoVoice.zip.sha256")
actual=$(shasum -a 256 "$work/OpenHinoVoice.zip" | awk '{ print $1 }')
if [[ ! $expected =~ ^[0-9a-f]{64}$ || $expected != "$actual" ]]; then
	fail "zip の sha256 が合いません（届いた zip は ${actual:0:12}）。何も入れ替えていません"
fi

mkdir "$work/unpacked"
ditto -x -k "$work/OpenHinoVoice.zip" "$work/unpacked"
if [[ $(ls -A "$work/unpacked") != OpenHinoVoice.app ]]; then
	fail "zip に OpenHinoVoice.app 以外のものが入っています。何も入れ替えていません"
fi
new=$work/unpacked/OpenHinoVoice.app

requirement() {
	codesign -d -r- "$1" 2>&1 | grep -E '^(# )?designated' || true
}

codesign --verify --strict "$new" || fail "署名が中身と合いません。何も入れ替えていません"
req=$(requirement "$new")
prefix="designated => identifier \"$bundle_id\" and certificate leaf = H\""
leaf=${req#"$prefix"}
if [[ $req != "$prefix"* || ! $leaf =~ ^[0-9a-fA-F]{40}\"$ ]]; then
	fail "署名がビルド機の証明書と ${bundle_id} によるものではありません（${req:-要件なし}）。何も入れ替えていません"
fi
if [[ $req != "$(cat "$work/requirement.txt")" ]]; then
	fail "署名の要件が、ビルド機が配信している記録と合いません。何も入れ替えていません"
fi
if [[ -d $dest && $(requirement "$dest") != "$req" ]]; then
	echo "前の .app と署名の証明書が違います。起動したら、アクセシビリティとマイクの許可を出し直してください" >&2
fi
xattr -dr com.apple.quarantine "$new"

"$root/scripts/mac/install-app.sh" "$new"
echo "zip の sha256 は ${actual:0:12} です"
