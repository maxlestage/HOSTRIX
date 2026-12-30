# Configuration

[Documentation](README.md) · [English](../en/configuration.md) · [Español](../es/configuration.md)

hostrixd et hostrix-agent lisent `/etc/hostrix/hostrix.toml` (ou le fichier
donné par `--config`, ou dans `HOSTRIX_CONFIG`). Chaque réglage a une valeur par
défaut : un fichier vide fonctionne. L'exemple commenté est
[config/hostrix.example.toml](../../config/hostrix.example.toml).

- Tout réglage peut aussi être donné en variable : `HOSTRIX_<SECTION>__<CLÉ>`,
  deux tirets bas entre section et clé (`HOSTRIX_API__LISTEN=127.0.0.1:9000`,
  `HOSTRIX_BACKUPS__S3__SECRET_ACCESS_KEY=…`). Les secrets sont mieux
  donnés ainsi.
- **Ce qui se choisit depuis le tableau de bord** : les bases de données et les buckets de ce
  serveur (`PUT /v1/server/services/:service`). Le choix est gardé dans
  `/var/lib/hostrix/chosen.toml`, passe avant `hostrix.toml` et suit le serveur dans ses
  sauvegardes. La variable `HOSTRIX_DATABASES__ENABLED` (ou `HOSTRIX_OBJECTS__ENABLED`) le réserve
  à qui administre le système. De même la destination des sauvegardes (`PUT /v1/server/backups`),
  quand `[backups]` n'en a pas : elle est gardée avec ses clés dans `secrets/backups.toml`.
- `hostrix.env`, à côté de `hostrix.toml`, prend les mêmes réglages, un par
  ligne : c'est la place des secrets. Les variables du processus passent avant
  lui. Pour le créer :
  `sudo install -m 0640 -g hostrix /dev/null /etc/hostrix/hostrix.env`.
- Une clé inconnue est une erreur, et tous les problèmes sont signalés d'un
  coup : `hostrixd --check-config` (code de sortie 2 si quelque chose ne va pas).
- `hostrixd --print-config` affiche la configuration en vigueur, secrets masqués.
- `systemctl reload hostrixd` applique les limites du proxy ;
  `systemctl reload hostrix-agent` le pare-feu. Pour le reste : redémarrer.

## `[paths]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `data_dir` | `/var/lib/hostrix` | La base, les dépôts, constructions, artefacts, journaux, volumes et sauvegardes |

## `[api]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `listen` | `127.0.0.1:7070` | Où écoutent l'API et le tableau de bord |
| `dashboard_dir` | `/usr/share/hostrix/dashboard` | Le tableau de bord servi sur `/` |
| `public_url` | aucune | L'adresse du tableau de bord. En `https://`, dès qu'il y a des certificats (`proxy.acme_email`), HOSTRIX l'y publie lui-même, à un nom ou à l'adresse IPv4 publique du serveur, avec l'API et les webhooks ([comment](install.md#le-tableau-de-bord)). Un nom choisi depuis la page Serveur passe devant, sans la remplacer |
| `rate_limit_per_second`, `rate_limit_burst` | `20`, `50` | Requêtes permises par adresse |
| `trust_proxy` | `false` | Lire l'adresse du client dans `X-Forwarded-For` (seulement quand un autre proxy, qui l'écrit, publie l'API à la place de HOSTRIX) |

## `[proxy]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `http_port`, `https_port` | `80`, `443` | Les ports du proxy (aussi dans `hostrixd.socket`) |
| `certificates` | `acme` | `acme` : Let's Encrypt (avec `acme_email`) ; `local` : une autorité du serveur (serveurs internes ou de préproduction), sa racine à approuver dans `data_dir/ssl/local-authority.pem` |
| `acme_email` | aucune | Avec elle, chaque domaine d'une application reçoit un certificat Let's Encrypt, renouvelé 30 jours avant son expiration (plus tôt dans sa vie s'il est court) ; HTTP redirige alors vers HTTPS |
| `app_port_start`, `app_port_end` | `41000`, `41999` | Les ports locaux donnés aux instances |
| `max_body_mib` | `100` | Le plus grand corps de requête |
| `max_connections` | `10000` | Connexions clientes simultanées ; les suivantes attendent |
| `header_timeout_secs` | `10` | Temps laissé à un client pour envoyer ses en-têtes |
| `upstream_timeout_secs` | `60` | Temps laissé à une instance pour répondre |
| `cache_mib` | `128` | La mémoire pour les réponses gardées, de toutes les applications ([`[edge]`](apps.md#devant-lapplication)) ; `0` : aucune |
| `cache_object_mib` | `8` | La plus grande réponse gardée |
| `connections_per_address` | `1000` | Connexions simultanées d'une adresse ; les suivantes sont fermées (`0` : pas de limite) |

## `[builds]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `max_parallel` | `2` | Constructions simultanées |
| `timeout_secs` | `1800` | Construction la plus longue |
| `memory_mib` | `4096` | Mémoire d'une construction ; au-delà, elle est arrêtée et le journal le dit |
| `cpu_millis` | tous | Processeur d'une construction, en millièmes de CPU (`1500` : un et demi) |
| `disk_mib` | `10240` | Ce qu'une construction peut écrire dans son dossier ; au-delà, elle est arrêtée |
| `sandbox` | `true` | Lancer les commandes de construction dans un bac à sable (bubblewrap) : voir [Exploitation](operations.md#utilisateurs-et-sécurité) |
| `network` | `open` | `open` : le réseau du serveur, pour télécharger les dépendances ; `none` : coupé |

## `[deployments]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `auto_rollback` | `true` | Une version qui plante en boucle une fois en ligne (5 plantages en 5 minutes) est remplacée par la dernière version passée en ligne |
| `min_free_disk_mib` | `1024` | Le disque libre gardé pour construire ; en dessous, un déploiement est refusé avant toute construction |
| `artifacts_kept` | `5` | Les artefacts les plus récents gardés par application |
| `artifacts_max_age_days` | `0` | Les artefacts plus anciens partent (`0` : pas de limite) |
| `artifacts_max_mib` | `0` | Ce que peuvent peser les artefacts d'une application, les plus anciens partant d'abord (`0` : pas de limite) ; le plus récent et ceux des versions en service restent toujours |
| `previews` | `false` | Chaque pull request (jamais celle d'un fork) a son aperçu : un environnement `preview-<numéro>`, déployé à chaque push, à `preview-<numéro>-<app>.<domains.base>` |
| `preview_ttl_hours` | `72` | Un aperçu sans push depuis ce temps est supprimé (il part aussi quand sa pull request est fermée) |
| `look_every_secs` | `120` | Chaque dépôt suivi par une application est regardé à cet intervalle, pour les commits que personne n'a annoncés : un dépôt hors de GitHub, sans App GitHub, ou un push fait pendant un arrêt. `0` : jamais |
| `blue_green_keep_mins` | `30` | Avec la stratégie blue-green, la version d'avant reste prête ce temps pour revenir en arrière |
| `native_isolation` | `process` | Comment tournent les applications natives : `process` (processus de hostrixd) ou `systemd` : chacune un service à elle créé par hostrix-agent, sous un utilisateur Linux à elle (`DynamicUser` de systemd), son artefact en lecture seule dans `/app`, un dossier où écrire (`$STATE_DIRECTORY`), un `/tmp` à elle, les données et la configuration de HOSTRIX hors de vue, aucune capacité. Services, elles continuent pendant que HOSTRIX redémarre ou se met à jour, et sont reprises telles quelles ; processus, elles s'arrêtent et repartent avec lui |

## `[runtimes]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `install` | `true` | HOSTRIX installe les versions d'environnement d'exécution qui manquent au serveur (Node.js, Python, Go, Rust, Java, Maven, Gradle, .NET, Bun, Deno, Rythme, Facile), sommes de contrôle vérifiées, dans `data_dir/runtimes` ; `false` : seulement celles du serveur |
| `rythme_facile_url` | `https://pub-557c67d3ac8344c8a14acaf22f106562.r2.dev` | Où Rythme et Facile sont publiés (`https://`) |

## `[domains]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `base` | aucune | Chaque application reçoit `<nom>.<base>` ; le joker `*.<base>` doit pointer vers le serveur. Se choisit aussi depuis la page « Serveur » du tableau de bord, quand le fichier n'en dit rien |
| `server_addresses` | trouvées seules | Les adresses publiques du serveur, à dire quand il est derrière un routeur qui les traduit : un domaine personnalisé est vérifié s'il ne résout que vers elles |

## `[network]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `service_port_start`, `service_port_end` | `40000`, `40999` | Un port stable par application, pour les autres : `HOSTRIX_SERVICE_<NOM>` |
| `listen` | `["127.0.0.1"]` | Où écoutent les ports de service ; ajoutez `172.17.0.1` pour les conteneurs |
| `between_apps` | `open` | Ce que les applications atteignent les unes des autres : `open` (toutes) ou `restricted` (seulement ce qui a été donné à chacune). Voir [Exploitation](operations.md#applications-cloisonnées) |

## `[firewall]`

Appliqué par hostrix-agent. Voir [Exploitation](operations.md#pare-feu).

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `enabled` | `false` | L'agent l'applique-t-il |
| `ssh_ports` | `[22]` | Les ports SSH (jamais vide : le serveur doit rester joignable) |
| `open_tcp`, `open_udp` | `[]` | D'autres ports ouverts à tous (ceux du proxy le sont de toute façon) |
| `trusted` | `[]` | Adresses ou réseaux admis partout et jamais bannis |
| `trusted_interfaces` | `["docker0"]` | Interfaces admises partout (`br-*` pour toutes les `br-…`) |
| `cloud_metadata` | `false` | Les applications et les constructions peuvent-elles interroger l'hébergeur sur ce serveur (`169.254.169.254`) : chez certains, il répond ses clés. Root le peut toujours |
| `ping` | `true` | Répondre au ping (10 par seconde au plus) |
| `ssh_connections_per_minute` | `6` | Nouvelles connexions SSH par adresse et par minute |
| `ban_after_failures`, `failure_window_secs` | `5`, `600` | Échecs de connexion qui bannissent une adresse, et en combien de temps |
| `ban_secs`, `max_ban_secs` | `3600`, `604800` | Premier bannissement ; chaque suivant deux fois plus long, jusqu'au maximum |
| `nft` | `nft` | Le programme nftables |
| `confirm_secs` | `0` | Après un rechargement qui change ce qui entre, les secondes pendant lesquelles les nouvelles règles attendent `hostrix-agent --confirm-firewall` avant que les précédentes reviennent (0 : n'attend jamais ; 3600 au plus) |

## `[updates]`

Utilisé par hostrix-agent. Voir [Exploitation](operations.md#mises-à-jour).

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `auto` | `false` | Se mettre à jour tout seul |
| `url` | la dernière version sur GitHub | Où se trouvent `VERSION`, `RELEASE`, sa signature et l'archive (ou `file:///dossier`) |
| `check_every_hours` | `24` | Fréquence de vérification |
| `health_timeout_secs` | `60` | Temps laissé au nouveau hostrixd pour répondre avant d'être remis en arrière |
| `public_keys` | `[]` | Les clés qui signent les versions (64 chiffres hexadécimaux chacune) ; nécessaires à `auto` et à la mise à jour des nœuds, données à chaque nœud à son inscription |
| `node_timeout_secs` | `300` | Temps laissé à chaque nœud pour revenir sur son nouveau programme avec ses instances (au moins 30) |

## `[storage]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `volume_quota_mib` | `10240` | Ce que tous les volumes d'une application peuvent contenir ; une alerte à 90 % |
| `keep_deleted_days` | `30` | Jours pendant lesquels les volumes d'une application supprimée sont gardés de côté ; `0` : effacés avec elle |

## `[metrics]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `keep_days` | `90` | Jours pendant lesquels les heures d'usage de chaque application sont gardées en base (1 à 730) ; voir [Applications](apps.md#ce-quune-application-a-utilisé-au-fil-des-jours) |

## `[tracing]`

Comment les requêtes sont suivies à travers le proxy ; voir
[Applications](apps.md#suivre-une-requête--les-traces). Lu au démarrage de
HOSTRIX.

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `sample_percent` | `100` | Sur cent traces que le proxy commence, combien sont enregistrées (0 à 100) |
| `continue_incoming` | `true` | Une requête qui arrive avec un `traceparent` reste dans sa trace, enregistrée ou non comme elle le dit ; `false` : chaque requête commence la sienne |
| `keep` | `10000` | Les spans gardés en mémoire, les plus récents (100 à 1000000) |
| `otlp_endpoint` | `""` | Un collecteur OpenTelemetry auquel les spans sont envoyés (OTLP sur HTTP, `http://127.0.0.1:4318`) ; vide : pas d'envoi |
| `export_every_secs` | `5` | Secondes entre deux envois (1 à 300) |

## `[backups]`

Voir [Exploitation](operations.md#sauvegardes).

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `every_hours` | `24` | Fréquence |
| `keep` | `7` | Sauvegardes gardées sur chaque destination : les plus récentes |
| `keep_daily`, `keep_weekly`, `keep_monthly` | `0` | En plus, la dernière de chacun de ces jours, de ces semaines et de ces mois |
| `check_every_hours` | `168` | Fréquence à laquelle une sauvegarde de chaque destination est restaurée à part, pour savoir qu'elle peut l'être ; `0` : jamais |
| `rpo_hours`, `rto_minutes` | `0` | Les heures de données qui peuvent être perdues et les minutes que peut prendre une restauration, au plus, pour le serveur et les applications sans objectifs à elles : mesurées, et alertées quand elles sont dépassées ; `0` : pas d'objectif |
| `dir` | aucune | Une destination dossier (un autre disque) |
| `s3.endpoint`, `s3.bucket`, `s3.prefix`, `s3.access_key_id`, `s3.secret_access_key` | aucune | Une destination compatible S3 (Cloudflare R2, Scaleway, OVHcloud, AWS…) |
| `[[backups.destinations]]` | aucune | D'autres destinations : un `name`, et soit `dir`, soit `s3.…` comme ci-dessus. `dir` et `s3` de `[backups]` se nomment `folder` et `bucket` |
| `country` | aucun | Le pays de `dir` et de `s3`, en deux lettres (`FR`) ; chaque destination de `[[backups.destinations]]` a le sien. Il compte pour les applications dont [les données restent dans un pays](servers.md#choisir-la-région-le-pays-et-séparer-les-instances) |
| `passphrase` | aucune | Scelle les clés du serveur à côté de chaque sauvegarde : les sauvegardes et elle suffisent à un nouveau serveur (mieux : `HOSTRIX_BACKUPS__PASSPHRASE` ; 12 caractères ou plus) |

## `[alerts]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `server_name` | `hostrix` | Nommé dans chaque alerte |
| `cooldown_minutes` | `15` | La même alerte n'est pas renvoyée avant ce délai |
| `push` | `true` | Chacun peut être prévenu sur ses propres appareils (*Mon compte → Notifications*) ; demande `api.public_url` en `https://` |
| `push_services` | aucun | Services de notification de navigateurs en plus de ceux d'Apple, Google, Mozilla et Microsoft (`push.example.com`, `*.example.com`) |
| `smtp.host`, `smtp.port`, `smtp.security`, `smtp.username`, `smtp.password`, `smtp.from` | aucune | Le serveur de courrier des canaux e-mail (`starttls`, `tls` ou `none`) |
| `[[alerts.channels]]` | aucun | `name`, `kind` (`email`, `slack`, `discord`, `ntfy`, `telegram`, `webhook`, `plugin`), `to` (les adresses, ou l'identifiant du chat Telegram), `url` ou `plugin` (le nom d'un [plugin](#plugins) installé), `secret` pour les webhooks signés, le jeton de ntfy ou celui du robot Telegram. D'autres s'ajoutent sans redémarrer depuis la page [Alertes](operations.md#surveillance-et-alertes) |
| `[[alerts.rules]]` | aucune | `min_severity` et `channels` ; sans règle, avertissements et alertes critiques vont partout |
| `[[alerts.thresholds]]` | aucune | Vos propres alertes sur une durée : `name`, `on` (`server` par défaut, `apps`, ou le nom d'une application), `metric`, `above`, `for_minutes` (1 à 1440), `severity` (`warning` par défaut, ou `critical`) ; voir [Exploitation](operations.md) |

## `[plugins]`

Des canaux d'alerte écrits par d'autres : voir [Plugins](operations.md#plugins).
Ce qui change ici compte au redémarrage de hostrixd.

| Clé | Défaut | Sens |
| --- | --- | --- |
| `enabled` | `false` | Si les plugins externes tournent ; `false` les arrête tous |
| `timeout_secs` | `20` | Le temps que peut prendre une exécution (5 à 60) |
| `memory_mib` | `128` | La mémoire d'une exécution, sans compter les fichiers du plugin (32 à 1024) |
| `private_hosts` | aucun | Les noms qui peuvent mener à une adresse privée (un ntfy chez vous) : refusée partout ailleurs |
| `[[plugins.publishers]]` | aucun | À qui l'on fait confiance : `name`, `keys` (clés publiques, deux pendant un changement), `plugins` et `services` (les seuls noms qu'il peut signer), `url` (où on les lit, nécessaire pour `services` : une adresse en https, ou un dossier du serveur). Voir [Services](services.md#les-services-que-dautres-publient) |
| `[plugins.given.<plugin>]` | aucun | Ce qu'un plugin reçoit : `settings` (il les lit : jamais un secret), `secrets` (il ne les voit jamais ; plutôt par `HOSTRIX_PLUGINS__GIVEN__<PLUGIN>__SECRETS__<NOM>`), `hosts` (ce qu'est `$server` dans son manifeste) |

## `[repositories]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `keep_unused_days` | `14` | Un dépôt inutilisé depuis ce délai est supprimé |
| `max_cache_mib` | `10240` | Au-delà de cette taille, les moins récemment utilisés partent d'abord |

## `[cluster]`

Comment ajouter un nœud, et quelles applications y vont : [Plusieurs serveurs](servers.md).

Les nœuds de la grappe se connectent au Control Plane en TLS mutuel : chacun
est enregistré (`POST /v1/nodes`), reçoit une fois son certificat et ses clés,
et peut être révoqué (`DELETE /v1/nodes/:name`). Les nœuds n'écoutent sur rien.

Sur la machine d'un nœud, `hostrix-node` (dans l'archive, avec
`hostrix-node.service`) tourne avec l'inscription enregistrée dans
`/etc/hostrix/node.json` et `/etc/hostrix/node.env` qui contient
`HOSTRIX_NODE_ENROLLMENT=/etc/hostrix/node.json` et
`HOSTRIX_NODE_CONTROL=<hôte>:443`. Il lance les instances avec le même
runtime que hostrixd, envoie un battement de cœur toutes les 10 secondes, se
reconnecte seul, et s'arrête (code 3) quand le Control Plane le refuse.
Seul, un nœud continue : les instances validées par le Control Plane sont
gardées dans `<data-dir>/state` (lisible par son seul utilisateur : leurs
variables contiennent les secrets) et relancées s'il redémarre ; ses événements
y sont mis en file (10 000 au plus, une alerte dit combien ont été perdus
au-delà). Reconnecté, il dit ce qu'il exécute et envoie ses événements, chacun
publié une fois et retiré une fois acquitté.

Une instance ne va que sur un nœud qui porte chaque étiquette demandée
(`PUT /v1/nodes/:name/labels`), a la mémoire, le processeur et les ports, est
en ligne et n'est pas mis à l'écart ; parmi eux, sur celui qui en a le moins de
son application, puis qui a le plus de mémoire libre. `POST /v1/nodes/:name/drain` met un nœud à l'écart,
`…/reintegrate` le reprend ; un nœud perdu puis revenu reste à l'écart jusqu'à
sa réintégration. `POST /v1/apps/:id/placement` dit où iraient les instances,
ou toutes les raisons pour lesquelles elles ne le peuvent pas.

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `enabled` | `false` | Des nœuds se connectent, sur le port HTTPS de HOSTRIX : il lui faut une adresse en `https://`. Se choisit aussi dans la page *Nœuds* |
| `listen` | aucune | Un port à eux, en plus (`0.0.0.0:7443`), pour un serveur sans cette adresse |
| `heartbeat_timeout_secs` | `30` | Un nœud silencieux depuis ce temps est perdu |

## `[region]`

Quand ce serveur est celui d'une région d'un HOSTRIX global :
[Un serveur complet par région](servers.md#un-serveur-complet-par-région).

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `enrollment` | aucune | Le fichier donné par le serveur global (`hostrix clusters NOM --register RÉGION --save FICHIER`) ; aucune : ce serveur est seul |
| `control` | aucune | Où est le serveur global (`cloud.example.com:7443`) ; va avec `enrollment`. Plusieurs, séparées par des virgules, quand il est sur [plusieurs serveurs](servers.md#le-control-plane-sur-plusieurs-serveurs) |
| `orders` | `true` | S'il peut déployer, redémarrer et mettre à l'échelle les applications de ce serveur ; sinon il les voit seulement |
| `audit` | `false` | Si son [journal d'audit](operations.md#un-seul-endroit-pour-tous-les-journaux) lui est donné : qui a fait quoi ici, depuis où |

## `[compute]`

Des machines virtuelles sur ce serveur : [Machines virtuelles](servers.md#machines-virtuelles).
Après un changement : `systemctl restart hostrix-machines hostrixd`.

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `enabled` | `false` | Si ce serveur crée des machines |
| `cpus` | `2` | Les processeurs de ses machines, toutes ensemble ; `0` : aucune ici, seulement chez les hébergeurs |
| `memory_mib` | `4096` | Leur mémoire, toutes ensemble |
| `disk_mib` | `40960` | Leur disque, toutes ensemble |
| `listen` | `127.0.0.1` | Où répond leur SSH : depuis le serveur seulement ; `0.0.0.0` : depuis partout |
| `ssh_port_start`, `ssh_port_end` | `42000`, `42099` | Les ports de leur SSH, un par machine |
| `entrances` | aucune | Où les [réseaux privés](servers.md#des-réseaux-privés) peuvent avoir des entrées depuis le dehors : des adresses de ce serveur, avec des ports ou non (`203.0.113.5`, `0.0.0.0:20000-29999`) |
| `vpn` | aucun | Où téléphones, ordinateurs et autres réseaux trouvent ce serveur pour entrer dans un [réseau privé](servers.md#depuis-un-téléphone-ou-depuis-une-autre-région) par WireGuard : un nom ou une adresse, et un port en UDP (`cloud.example.com:51820`) |
| `emulate` | `false` | Les faire tourner même sans KVM : bien plus lent, pour un essai |
| `microvm` | `false` | En faire des microVM : ni bus PCI ni écran, donc moins de QEMU à attaquer pour une machine. Sur x86_64 avec KVM, et pas avec toutes les images ; à partir de leur prochain démarrage |
| `[[compute.images]]` | aucune | Vos propres images, avec cloud-init : `name`, `url` (HTTPS), `checksum` (SHA-256 ou SHA-512), `user`, `arch` (`x86_64` par défaut) |
| `[compute.providers.NOM]` | aucun | Un [hébergeur](servers.md#des-machines-chez-un-hébergeur) à qui demander des machines sous ce nom, et à payer : `kind` (`hetzner`), `token` (plutôt dans `hostrix.env`), `location`, `arch` (`x86_64` par défaut), et au plus, toutes ensemble, `cpus`, `memory_mib`, `disk_mib` |

## `[databases]`

Les bases de données des applications : [Bases de données](storage.md#bases-de-données). Pas
`[database]`, qui est celle de HOSTRIX lui-même. Demande Docker. Après un changement :
`systemctl restart hostrixd`, et `hostrix-agent` aussi quand les applications sont séparées.

| Clé | Défaut | Sens |
| --- | --- | --- |
| `enabled` | `false` | Si ce serveur fait tourner des bases de données |
| `cpus` | `2` | Les processeurs qu'elles ont, toutes ensemble |
| `memory_mib` | `2048` | Leur mémoire, toutes ensemble |
| `disk_mib` | `20480` | Leur disque, toutes ensemble |
| `keep_days` | `7` | Pendant combien de jours chacune peut redevenir [ce qu'elle était à n'importe quelle seconde](storage.md#comme-elle-était-à-nimporte-quelle-seconde), 365 au plus |
| `port_start`, `port_end` | `43000`, `43099` | Les ports de la boucle locale où elles écoutent, un pour chacune |

## `[objects]`

Les buckets, pour les programmes qui parlent S3 : [Buckets](storage.md#buckets).

| Clé | Par défaut | Signification |
| --- | --- | --- |
| `enabled` | `false` | Si ce serveur a des buckets |
| `listen` | `127.0.0.1:9000` | Où ils répondent, sur ce serveur |
| `domain` | aucun | Le nom où ils sont publiés, en HTTPS (`s3.example.com`) : son DNS mène ici, et il demande `proxy.acme_email` ; sans lui, ils ne sont que sur ce serveur |
| `check_days` | `30` | Après combien de jours un objet est relu, pour trouver ce qui a été altéré |

## `[copies]`

Les disques des machines virtuelles, les disques à part et les buckets, copiés ailleurs :
[Copies ailleurs](storage.md#copies-ailleurs).

| Clé | Par défaut | Signification |
| --- | --- | --- |
| `to` | aucune | Les destinations de `[backups]` où elles vont, par leur nom (`folder`, `bucket`, ou les vôtres) ; vide : rien n'est copié |
| `buckets_every_minutes` | `15` | Après combien de minutes un bucket ou une base est regardé de nouveau |
| `disks_every_hours` | `24` | Après combien d'heures un disque l'est |
| `keep`, `keep_daily`, `keep_weekly` | `3`, `7`, `4` | Celles gardées de chacun : les plus récentes, puis la dernière de chaque jour, de chaque semaine |
| `keep_removed_days` | `30` | Pendant combien de jours celles de ce qui a été supprimé sont gardées |

## `[quorum]`

Quand le même HOSTRIX est sur plusieurs serveurs, dont un seul dirige :
[Le Control Plane sur plusieurs serveurs](servers.md#le-control-plane-sur-plusieurs-serveurs).

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `listen` | aucune | Où les autres serveurs se connectent (`0.0.0.0:7444`) ; aucune : ce serveur est seul |
| `name` | aucun | Son nom parmi eux (`cloud-1`) |
| `address` | aucune | Où les autres le joignent (`cloud-1.example.com:7444`) |
| `ticket` | aucun | Le fichier donné pour les rejoindre (`hostrix quorum --add NOM --address ADRESSE --save FICHIER`) ; aucun : le premier serveur |

## `[autoscaling]`

Les limites du scaling automatique pour tout le serveur ; la politique de
chaque environnement dit quand (`PUT /v1/apps/:id/autoscaling`). Sur un seul
serveur, plus d'instances se partagent son CPU et sa mémoire : elles aident une
application qui ne sait pas utiliser plusieurs cœurs, elles ne la rendent
jamais hautement disponible.

| Clé | Défaut | Sens |
| --- | --- | --- |
| `enabled` | `true` | Suivre les politiques |
| `every_secs` | `30` | Tous les combien la charge est regardée |
| `max_instances` | `32` | Le plus d'instances de toutes les applications ensemble |
| `memory_reserve_mib` | `512` | Jamais d'instance en plus s'il resterait moins de mémoire libre |

## `[healing]`

Ce que HOSTRIX peut réparer seul, pour chaque type de panne de
`GET /v1/status`. **Ce qui peut perdre des données est toujours demandé à une
personne, quoi qu'il soit écrit ici.**

| Clé | Défaut | Sens |
| --- | --- | --- |
| `enabled` | `true` | Réparer, ou demander ; sinon, seulement alerter |
| `max_per_hour` | `10` | Le plus de réparations lancées sans personne en une heure, pour tout le serveur : au-delà, quelque chose de plus grave se passe |
| `answer_hours` | `24` | Combien de temps une question attend ; sans réponse, c'est non |
| `advice` | `true` | Chercher chaque heure [ce qu'il faut recommander](advice.md) |
| `advice_days` | `7` | Combien de jours une recommandation peut être approuvée |

`[healing.policy.<type>]` ne change, pour un type, que ce qu'il dit :

| Clé | Sens |
| --- | --- |
| `mode` | `off` (alerter seulement), `ask` (une personne à chaque fois), `auto` |
| `min_confidence` | En dessous de cette confiance dans le diagnostic (en pour cent), une personne est consultée |
| `after_secs` | Combien de temps la panne doit d'abord durer |
| `attempts`, `within_secs` | Combien de fois chaque réparation est essayée, en combien de temps |
| `wait_secs` | Entre deux essais, doublé à chaque fois |

| Panne | Défaut |
| --- | --- |
| `process`, `proxy` | `auto` après 1 min, 3 essais en une heure |
| `tcp`, `http` | `auto` après 2 et 3 min, 2 essais en une heure |
| `certificate`, `backup` | `auto` après 1 h, 3 essais en un jour |
| `disk`, `memory`, `corruption` | `ask` |
| `cpu`, `node` | `off` |

## `[keys]`

Combien de temps servent les [clés du serveur](operations.md#les-clés-du-serveur).

| Clé | Défaut | Sens |
| --- | --- | --- |
| `rotate_secrets_days` | `0` | La clé maîtresse des secrets est remplacée quand elle a tant de jours ; `0` : seulement quand on le demande |
| `keep_retired_days` | `400` | Combien de temps une clé remplacée est gardée, pour les sauvegardes faites avec elle |

## `[compliance]`

Ce que [l'installation exige d'elle-même](operations.md#ce-que-linstallation-exige-delle-même), vérifié chaque jour.

| Clé | Défaut | Sens |
| --- | --- | --- |
| `second_factor` | `[]` | Les rôles dont les personnes ont besoin d'un second facteur |
| `token_days` | — | L'âge que peut avoir un jeton ou une clé de programme, en jours |
| `backup_hours` | — | L'âge que peut avoir la dernière sauvegarde de ce qui tourne, en heures |
| `vulnerabilities` | — | La moindre note des vulnérabilités à corriger ou accepter : `low`, `medium`, `high` ou `critical` |
| `fix_days` | `30` | En combien de jours |
| `block` | `false` | Refuse un build qui en apporterait une, ou en garderait une au-delà de son délai |
| `audit_forwarded` | `false` | Le journal d'audit doit être envoyé ailleurs (`[audit]`) |

## `[audit]`

Où va le [journal d'audit](operations.md#un-seul-endroit-pour-tous-les-journaux) en plus de ce serveur.

| Clé | Défaut | Sens |
| --- | --- | --- |
| `forward_url` | — | L'adresse qui le prend, en lignes de JSON (`https://`) ; aucune : il reste ici |
| `authorization_file` | — | Le fichier qui contient ce qui est envoyé là-bas comme `Authorization` |
| `source` | son hôte | Le nom de ce serveur là-bas |

## `[security]`

Ce qui est su de [ce qui tourne](operations.md#ce-qui-tourne--bibliothèques-vulnérabilités-provenance).

| Clé | Défaut | Sens |
| --- | --- | --- |
| `vulnerabilities` | `off` | Qui connaît les vulnérabilités des bibliothèques : `off` (personne n'est interrogé) ou `osv` (osv.dev : leurs noms et leurs versions quittent le serveur) |
| `osv_url` | `https://api.osv.dev` | L'adresse d'OSV, ou d'un miroir (`https://`) |
| `alert_from` | `high` | Le moins qui est annoncé : `low`, `medium`, `high` ou `critical` |
| `anomalies` | `true` | Annonce [ce que les personnes et les programmes ne font jamais](operations.md#ce-qui-est-inhabituel), d'après le journal d'audit |

## `[log]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `level` | `info` | `info`, `debug`, ou par crate : `hostrix_deploy=debug,info` |
| `format` | `text` | `text` ou `json` |

## `[database]`

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `encryption_key` | créée au premier démarrage | La clé de la base (64 chiffres hexadécimaux) ; sinon dans `data_dir/secrets/database.key` : gardez-en une copie |
| `cache_mb` | `64` | Mémoire pour les pages |
| `backup` | `true` | Instantanés de la base, restaurés d'eux-mêmes dans un dossier de base vide |
| `backup_dir` | `data_dir/backups/database` | Où, de préférence sur un autre disque |
| `snapshot_every_minutes`, `keep_snapshots` | `60`, `7` | Fréquence, nombre |
| `restore_required` | `false` | Refuser de démarrer sur une base vide quand la sauvegarde ne contient rien |

## `[oidc]`

Le fournisseur avec lequel on peut se connecter, à côté du mot de passe : comment,
dans [Se connecter avec un fournisseur](operations.md#se-connecter-avec-un-fournisseur).

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `issuer` | aucun | Son émetteur (`https://accounts.google.com`). Aucun : mots de passe seulement. Demande `api.public_url` |
| `name` | `SSO` | Son nom sur le bouton du tableau de bord |
| `client_id` | vide | L'identifiant qu'il a donné à HOSTRIX |
| `client_secret` | aucun | Son secret ; plutôt dans `hostrix.env`, sous `HOSTRIX_OIDC__CLIENT_SECRET` |
| `trust_unverified_email` | `false` | Si une adresse compte quand le fournisseur ne dit pas l'avoir vérifiée : seulement pour un fournisseur qui ne connaît que les vôtres |

## `[github]`

L'application GitHub au nom de laquelle HOSTRIX agit. Le plus simple est de n'en
mettre aucune ici : la page **GitHub** du tableau de bord la crée et la relie
([comment](install.md#relier-github)). Pour en donner une à vous, `app_id`,
`private_key_path` et `webhook_secret` ensemble ; elle passe alors avant celle du
tableau de bord.

| Clé | Par défaut | Sens |
| --- | --- | --- |
| `url` | `https://github.com` | D'où viennent les dépôts : GitHub, un GitHub Enterprise Server, ou un miroir (`file:///srv/git`) |
| `api_url` | `https://api.github.com` | Son API (`https://<serveur>/api/v3` pour GitHub Enterprise) |
| `app_id` | aucun | Son numéro |
| `private_key_path` | aucun | Sa clé privée (PEM) |
| `webhook_secret` | aucun | Le secret de son webhook, qui pointe vers `https://<public_url>/v1/webhooks/github` |
