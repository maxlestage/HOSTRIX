# WordPress reads the parts of the address of its database:
# mysql://account:password@host:port/name
set -eu
rest=${DATABASE_URL#*://}
who=${rest%%@*}
where=${rest#*@}
export WORDPRESS_DB_USER="${who%%:*}" WORDPRESS_DB_PASSWORD="${who#*:}"
export WORDPRESS_DB_HOST="${where%%/*}" WORDPRESS_DB_NAME="${where#*/}"
unset DATABASE_URL
exec docker-entrypoint.sh apache2-foreground
