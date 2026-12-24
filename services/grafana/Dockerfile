FROM docker.io/grafana/grafana:13.4.1-slim@sha256:71d6021847b5a4699e9cc1559a90325e978189fff475cd5008d8e7be248dfe91
ENTRYPOINT ["/bin/sh", "-c", "GF_SERVER_HTTP_PORT=$PORT exec /run.sh"]
