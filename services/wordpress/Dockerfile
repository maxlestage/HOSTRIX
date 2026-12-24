FROM docker.io/library/wordpress:7.2.0-php8.5-apache@sha256:d010d86f6888f30257e8dc9c296b3337e82f674fd9073ec771f6378514a9bdc6
# Apache listens where HOSTRIX says, as any user.
RUN echo 'Listen ${PORT}' > /etc/apache2/ports.conf \
 && sed -i 's/\*:80/*:${PORT}/' /etc/apache2/sites-available/000-default.conf
COPY start.sh /usr/local/bin/start-hostrix
ENTRYPOINT ["/bin/sh", "/usr/local/bin/start-hostrix"]
