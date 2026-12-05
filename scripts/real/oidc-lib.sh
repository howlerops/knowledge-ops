# Shared by scripts/real/oidc.sh and oidc-ctl.sh (spec 0083). Sourced, not run.
# Needs: WORK (the temp dir), REPO, ISSUER_HOST, DEX_PORT, SRV_PORT, UI.

DEX_NAME=w83-dex
DB_URL=postgres://ko@127.0.0.1:55432/ko_w83

# One shared cert environment: nothing here may go through the proxy.
oidc_env() {
  unset HTTPS_PROXY https_proxy HTTP_PROXY http_proxy ALL_PROXY all_proxy
  export NO_PROXY=localhost,127.0.0.1,$ISSUER_HOST no_proxy=localhost,127.0.0.1,$ISSUER_HOST
}

gen_certs() {
  mkdir -p "$WORK/dex"
  (
    cd "$WORK/dex"
    openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 2 \
      -subj "/CN=w83 throwaway test CA" -addext "basicConstraints=critical,CA:TRUE" \
      -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null
    openssl req -newkey rsa:2048 -nodes -keyout dex.key -out dex.csr -subj "/CN=$ISSUER_HOST" 2>/dev/null
    printf 'subjectAltName=DNS:%s,DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\nkeyUsage=digitalSignature,keyEncipherment\nbasicConstraints=CA:FALSE\n' \
      "$ISSUER_HOST" >ext.cnf
    openssl x509 -req -in dex.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out dex.pem -days 2 -extfile ext.cnf 2>/dev/null
    chmod 755 . && chmod 644 ./*.pem ./*.key
    openssl x509 -in dex.pem -pubkey -noout | openssl pkey -pubin -outform der \
      | openssl dgst -sha256 -binary | base64 >spki.b64
  )
  sed "s/@ISSUER_HOST@/$ISSUER_HOST/g" "$REPO/deploy/dex/config.test-tls.yaml" >"$WORK/dex/config.yaml"
  chmod 644 "$WORK/dex/config.yaml"
}

dex_wait() {
  local i
  for i in $(seq 150); do
    curl -fsS --cacert "$WORK/dex/ca.pem" "https://$ISSUER_HOST:$DEX_PORT/dex/.well-known/openid-configuration" >/dev/null 2>&1 && return 0
    sleep 0.2
  done
  docker logs "$DEX_NAME" 2>&1 | tail -20
  return 1
}

dex_start() {
  docker rm -f "$DEX_NAME" >/dev/null 2>&1 || true
  docker run -d --name "$DEX_NAME" --network host \
    -v "$WORK/dex/config.yaml:/etc/dex/config.yaml:ro" -v "$WORK/dex:/certs:ro" \
    dexidp/dex:latest dex serve /etc/dex/config.yaml >/dev/null
  dex_wait
}

# New container process, memory storage: new signing keys.
dex_restart() { docker restart "$DEX_NAME" >/dev/null && dex_wait; }

jwks_kids() {
  curl -fsS --cacert "$WORK/dex/ca.pem" "https://$ISSUER_HOST:$DEX_PORT/dex/keys" \
    | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>console.log(JSON.parse(s).keys.map(k=>k.kid.slice(0,8)).join(",")))'
}

# server_start <nodb|db> [trust|notrust] [port]
server_start() {
  local mode=$1 trust=${2:-trust} port=${3:-$SRV_PORT}
  local -a env_trust=()
  [ "$trust" = trust ] && env_trust=(SSL_CERT_FILE="$WORK/dex/ca.pem")
  local -a env_db=()
  [ "$mode" = db ] && env_db=(KO_DATABASE_URL="$DB_URL")
  [ "$trust" = notrust ] && unset SSL_CERT_FILE SSL_CERT_DIR
  mkdir -p "$WORK/vault"
  [ -f "$WORK/master.key" ] || openssl rand -base64 32 >"$WORK/master.key"
  env "${env_trust[@]}" "${env_db[@]}" \
    KO_BIND=127.0.0.1:$port \
    KO_PUBLIC_URL=http://localhost:$port \
    KO_OIDC_ISSUER=https://$ISSUER_HOST:$DEX_PORT/dex \
    KO_OIDC_CLIENT_ID=knowledge-ops \
    KO_OIDC_CLIENT_SECRET=local-only-client-secret \
    KO_OIDC_NAME=Dex \
    KO_OIDC_ALLOWED_DOMAINS=example.com \
    KO_DEV_ADMIN_EMAIL=test@example.com \
    KO_VAULT_DIR="$WORK/vault" KO_MASTER_KEY="$(cat "$WORK/master.key")" \
    KO_UI_DIR="$UI" \
    KO_PROVIDER=openai KO_OPENAI_BASE_URL=https://api.z.ai/api/coding/paas/v4 KO_MODEL=glm-5.4 \
    KO_MODEL_THINKING=off OPENAI_API_KEY=placeholder \
    RUST_LOG=info,ko_api=debug,ko_auth=debug \
    "$WORK/ko-server" >>"$WORK/server-$port.log" 2>&1 &
  echo $! >"$WORK/server-$port.pid"
  echo "$mode" >"$WORK/server-$port.mode"
  local i pid=$!
  for i in $(seq 150); do
    curl -fsS "http://127.0.0.1:$port/healthz" >/dev/null 2>&1 && return 0
    kill -0 "$pid" 2>/dev/null || { tail -20 "$WORK/server-$port.log"; echo "server exited"; return 1; }
    sleep 0.2
  done
  return 1
}

server_stop() {
  local port=${1:-$SRV_PORT} pid
  pid=$(cat "$WORK/server-$port.pid" 2>/dev/null) || return 0
  kill "$pid" 2>/dev/null || true
  for _ in $(seq 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
  kill -9 "$pid" 2>/dev/null || true
  rm -f "$WORK/server-$port.pid"
}

# Same mode, new process.
server_restart() {
  local mode
  mode=$(cat "$WORK/server-$SRV_PORT.mode")
  server_stop
  server_start "$mode"
}
