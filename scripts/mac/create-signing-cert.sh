#!/bin/bash
# make app が署名に使う自己署名の証明書を作り、ビルド機のログインキーチェーンに入れる（ADR 0004）。
# ビルド機で一度だけ手で流す。途中でログインキーチェーンのパスワードを聞く。
# 秘密鍵はキーチェーンの中にだけ置き、作業用のファイルは終わるときに消す。済んでいる手順は飛ばす。
# --check を付けると何も変えず、署名に使えるかを確かめて、使えれば証明書の SHA-1 を出す（make app が使う）。
set -euo pipefail

CERT_NAME='OpenHinoVoice Local Signing'
# 期限が切れても署名の要件は変わらないが、作り直さずに済むよう長くとる
DAYS=7300
keychain="$HOME/Library/Keychains/login.keychain-db"

# 証明書の SHA-1 を出す。なければ空、複数あれば失敗する
identity() {
	local hashes
	hashes=$(security find-identity -p codesigning "$keychain" |
		awk -v name="\"$CERT_NAME\"" 'index($0, name) { print $2 }' | sort -u)
	if [[ $(printf '%s' "$hashes" | grep -c . || true) -gt 1 ]]; then
		echo "証明書「${CERT_NAME}」がキーチェーンに複数あります。キーチェーンアクセスで 1 つだけ残してください" >&2
		return 1
	fi
	printf '%s' "$hashes"
}

# 証明書と公開鍵のハッシュが同じ秘密鍵を探し、「同じラベルの鍵の数、ラベル、partition の一覧」をタブ区切りで出す
key_info() {
	security dump-keychain -a "$keychain" | awk -v name="\"$CERT_NAME\"" '
		function flush() {
			if (class == "0x00000010") { label_of[hash] = label; partition_of[hash] = partition; count[label]++ }
			if (class == "0x80001000" && label == name) cert_hash = hash
		}
		/^keychain: / { flush(); class = label = hash = partition = ""; next }
		/^class: / { class = $2; next }
		/^    (0x00000001 <blob>|"labl"<blob>)=/ { sub(/^[^=]*=/, ""); label = $0; next }
		/^    (0x00000006 <blob>|"hpky"<blob>)=/ { sub(/^[^=]*=/, ""); hash = $1; next }
		/authorizations \(1\): partition_id/ { in_partition = 1; next }
		in_partition && /description: / { sub(/^ *description: /, ""); partition = $0; in_partition = 0 }
		END {
			flush()
			if (cert_hash != "" && cert_hash in label_of) {
				l = label_of[cert_hash]
				printf "%d\t%s\t%s\n", count[l], substr(l, 2, length(l) - 2), partition_of[cert_hash]
			}
		}'
}

# codesign の partition は apple:。これが鍵の partition の一覧にないと、署名のたびに確認の窓が出て止まる
codesign_allowed() {
	[[ ,$1, == *,apple:,* ]]
}

create() {
	local work pass
	umask 077
	work=$(mktemp -d)
	trap 'rm -rf "$work"' EXIT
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
	security import "$work/identity.p12" -k "$keychain" -f pkcs12 -P "$pass" -T /usr/bin/codesign
}

how_to_fix="ビルド機で一度だけ scripts/mac/create-signing-cert.sh を流してください"

if [[ ${1:-} == --check ]]; then
	hash=$(identity)
	if [[ -z $hash ]]; then
		echo "署名に使う証明書「${CERT_NAME}」がログインキーチェーンにありません。$how_to_fix" >&2
		exit 1
	fi
	IFS=$'\t' read -r _ _ partition <<<"$(key_info)"
	if ! codesign_allowed "${partition:-}"; then
		echo "codesign が、確認の窓を出さずに証明書「${CERT_NAME}」の鍵を使えるようになっていません。$how_to_fix" >&2
		exit 1
	fi
	echo "$hash"
	exit 0
fi

hash=$(identity)
if [[ -n $hash ]]; then
	echo "証明書「${CERT_NAME}」はすでにログインキーチェーンにあるため、作りません"
else
	create
	echo "証明書「${CERT_NAME}」をログインキーチェーンに入れました"
	hash=$(identity)
fi

IFS=$'\t' read -r count label partition <<<"$(key_info)"
if [[ -z ${label:-} ]]; then
	echo "証明書「${CERT_NAME}」の秘密鍵がログインキーチェーンに見つかりません。キーチェーンアクセスで証明書を消してから、もう一度流してください" >&2
	exit 1
fi
if codesign_allowed "$partition"; then
	echo "codesign はすでに、確認の窓を出さずにこの鍵を使えます"
	exit 0
fi
# security はラベルでしか鍵を選べない。同じラベルのほかの鍵まで変えないよう、1 つだけのときに限る
if [[ $count -ne 1 ]]; then
	cat >&2 <<EOF
ラベル「${label}」の鍵がほかにもあるため、この鍵だけを選んで変えられません。
ビルド機の画面の前で次を流し、codesign が鍵を使う確認が出たら、ログインのパスワードを入れて「常に許可」を押してください。
  cp /usr/bin/true "\$TMPDIR/ohv-sign" && codesign --force --sign $hash "\$TMPDIR/ohv-sign"
EOF
	exit 1
fi
echo "codesign が確認の窓を出さずに鍵を使えるようにします。ログインキーチェーンのパスワードを入れてください"
security set-key-partition-list -S "${partition:+$partition,}apple:" -s -t private -l "$label" "$keychain" >/dev/null
echo "済みました。make app で署名できます"
