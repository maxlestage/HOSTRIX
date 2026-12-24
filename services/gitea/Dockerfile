FROM docker.io/gitea/gitea:28.5.0-rootless@sha256:90653821ae0010ec43d8cc186521dc4a967f24c48b28cece3200468e5409da06
# Gitea wants its user to have a name; HOSTRIX runs it as one the image may
# not know.
ENV USER=git HOME=/var/lib/gitea/git
ENTRYPOINT ["/bin/sh", "-c", "GITEA__server__HTTP_PORT=$PORT exec /usr/bin/dumb-init -- /usr/local/bin/docker-entrypoint.sh"]
