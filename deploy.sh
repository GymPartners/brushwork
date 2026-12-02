#!/bin/sh
# Build Brushwork and serve site/ with nginx in Docker.
#
#   ./deploy.sh                 plain HTTP on port 8080
#   PORT=4029 TLS_CERT=/path/server.crt TLS_KEY=/path/server.key ./deploy.sh
#                               HTTPS (needed on a phone for video, offline
#                               mode and sharing; localhost works over HTTP)
#
# Settings can also live in deploy.env (not in git), e.g.
#   PORT=4029  TLS_CERT=...  TLS_KEY=...  CA_CERT=...  (CA_CERT is offered at /ca.crt)
set -e
cd "$(dirname "$0")"
[ -f deploy.env ] && . ./deploy.env
PORT=${PORT:-8080}
NAME=${NAME:-brushwork}
[ -f v1/build.py ] && python3 v1/build.py
web/build.sh
docker rm -f "$NAME" >/dev/null 2>&1 || true
if [ -n "$TLS_CERT" ] && [ -n "$TLS_KEY" ]; then
  [ -n "$CA_CERT" ] && cp "$CA_CERT" site/ca.crt
  docker run -d --name "$NAME" --restart unless-stopped -p "$PORT:443" \
    -v "$PWD/nginx-https.conf:/etc/nginx/conf.d/default.conf:ro" \
    -v "$TLS_CERT:/certs/server.crt:ro" -v "$TLS_KEY:/certs/server.key:ro" \
    -v "$PWD/site:/usr/share/nginx/html:ro" nginx:alpine >/dev/null
  URL="https://${HOST:-localhost}:$PORT/"
else
  docker run -d --name "$NAME" --restart unless-stopped -p "$PORT:80" \
    -v "$PWD/nginx-http.conf:/etc/nginx/conf.d/default.conf:ro" \
    -v "$PWD/site:/usr/share/nginx/html:ro" nginx:alpine >/dev/null
  URL="http://${HOST:-localhost}:$PORT/"
fi
sleep 1
curl -sfk -o /dev/null -w "HTTP %{http_code}\n" "$URL"
echo "Brushwork running on $URL"
