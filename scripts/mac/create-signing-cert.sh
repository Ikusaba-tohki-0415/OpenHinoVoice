#!/bin/bash
# make app が署名に使う自己署名の証明書を作り、署名専用のキーチェーンに入れる（ADR 0004）。
# ビルド機で一度だけ流す。人の入力は要らない。済んでいる手順は飛ばす。
# キーチェーンのパスワードはランダムに作り、リポジトリの外の、本人だけが読めるファイルに置く。
# 利用者のキーチェーンの検索リストには加えない。秘密鍵の作業用のファイルは終わるときに消す。
#   --check         何も作らず、試しに署名して使えるかを確かめ、使えれば証明書の SHA-1 を出す
#   --sign <パス>…  確かめてから、その証明書で署名する（make app が使う）
set -euo pipefail

CERT_NAME='OpenHinoVoice Local Signing'
# 期限が切れても署名の要件は変わらないが、作り直さずに済むよう長くとる
DAYS=7300
keychain=${OHV_SIGNING_KEYCHAIN:-$HOME/Library/Keychains/openhinovoice-signing.keychain-db}
password_file=${OHV_SIGNING_PASSWORD_FILE:-$HOME/.config/openhinovoice/signing-keychain-password}
# codesign が確認の窓を出して待っていると、これを過ぎても終わらない
SIGN_DEADLINE=30

how_to_fix="ビルド機で一度だけ scripts/mac/create-signing-cert.sh を流してください"

# パスワードを引数に出さないよう、security のコマンドを標準入力から渡す。{pw} をパスワードに置き換える
security_with_password() {
	local line=${1//\{pw\}/$(cat "$password_file")}
	printf '%s\n' "$line" | security -i >/dev/null
}

unlock() {
	if [[ ! -f $keychain || ! -f $password_file ]]; then
		echo "署名用のキーチェーン ${keychain} か、そのパスワードのファイルがありません。$how_to_fix" >&2
		return 1
	fi
	if ! security_with_password "unlock-keychain -p {pw} \"$keychain\""; then
		echo "署名用のキーチェーン ${keychain} を開けません。パスワードのファイルと合っていません" >&2
		return 1
	fi
}

# 証明書の SHA-1 を出す。なければ空、複数あれば失敗する
identity() {
	local hashes
	hashes=$(security find-identity -p codesigning "$keychain" |
		awk -v name="\"$CERT_NAME\"" 'index($0, name) { print $2 }' | sort -u)
	if [[ $(printf '%s' "$hashes" | grep -c . || true) -gt 1 ]]; then
		echo "証明書「${CERT_NAME}」が ${keychain} に複数あります" >&2
		return 1
	fi
	printf '%s' "$hashes"
}

# 期限つきで codesign を流す。期限を過ぎたら、見えない確認の窓で止まっているとみなして止める
sign() {
	local hash=$1
	shift
	if ! perl -e 'alarm shift; exec @ARGV' "$SIGN_DEADLINE" \
		codesign --force --keychain "$keychain" --sign "$hash" --timestamp=none "$@"; then
		echo "codesign が ${SIGN_DEADLINE} 秒以内に署名を終えませんでした。鍵を使う確認の窓で止まっている見込みです。$how_to_fix" >&2
		return 1
	fi
}

check() {
	local hash work
	unlock
	hash=$(identity)
	if [[ -z $hash ]]; then
		echo "署名に使う証明書「${CERT_NAME}」が ${keychain} にありません。$how_to_fix" >&2
		return 1
	fi
	work=$(mktemp -d)
	cp /usr/bin/true "$work/probe"
	if ! sign "$hash" "$work/probe" 2>"$work/err"; then
		cat "$work/err" >&2
		rm -rf "$work"
		return 1
	fi
	rm -rf "$work"
	printf '%s\n' "$hash"
}

create() {
	local pass search_list
	umask 077
	# 終わるときに消すので、関数の外からも見える変数にする
	work=$(mktemp -d)
	trap 'rm -rf "$work"' EXIT
	if [[ ! -f $password_file ]]; then
		mkdir -p "$(dirname "$password_file")"
		chmod 700 "$(dirname "$password_file")"
		/usr/bin/openssl rand -hex 32 >"$password_file"
		chmod 600 "$password_file"
	fi
	if [[ ! -f $keychain ]]; then
		# create-keychain が検索リストに加えることがあるので、前のリストに戻す
		search_list=$(security list-keychains -d user)
		security_with_password "create-keychain -p {pw} \"$keychain\""
		eval "security list-keychains -d user -s $search_list"
	fi
	# 自動では閉じない。make app の前に毎回開ける
	security_with_password "unlock-keychain -p {pw} \"$keychain\""
	security set-keychain-settings "$keychain"
	cat >"$work/openssl.cnf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $CERT_NAME
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF
	# security import が読める形の PKCS#12 を作るため、OS に入っている LibreSSL を使う
	/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days "$DAYS" -config "$work/openssl.cnf" \
		-keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
	pass=$(/usr/bin/openssl rand -hex 16)
	/usr/bin/openssl pkcs12 -export -name "$CERT_NAME" -inkey "$work/key.pem" -in "$work/cert.pem" \
		-out "$work/identity.p12" -passout "pass:$pass"
	security import "$work/identity.p12" -k "$keychain" -f pkcs12 -P "$pass" -T /usr/bin/codesign >/dev/null
	# codesign（partition apple:）が確認の窓を出さずに鍵を使えるようにする
	security_with_password "set-key-partition-list -S apple-tool:,apple: -s -k {pw} \"$keychain\""
}

case ${1:-} in
--check)
	check
	;;
--sign)
	shift
	hash=$(check)
	sign "$hash" "$@"
	;;
'')
	if [[ -f $keychain && -f $password_file ]] && unlock && [[ -n $(identity) ]]; then
		echo "証明書「${CERT_NAME}」はすでに ${keychain} にあるため、作りません"
	else
		create
		echo "証明書「${CERT_NAME}」を ${keychain} に入れました"
	fi
	check >/dev/null
	echo "済みました。make app で署名できます"
	;;
*)
	echo "使い方: $0 [--check | --sign <パス>…]" >&2
	exit 2
	;;
esac
