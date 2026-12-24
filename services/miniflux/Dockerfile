FROM docker.io/miniflux/miniflux:2.3.7@sha256:7dee4a95e5b8a954f95568d5ac9dac4571e7ff41a4432cbe9d59d5f8e4b0a58a
CMD ["/bin/sh", "-c", "export DATABASE_URL=\"$DATABASE_URL?sslmode=disable\" && exec /usr/bin/miniflux"]
