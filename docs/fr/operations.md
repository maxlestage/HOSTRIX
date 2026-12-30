# Exploitation

[Documentation](README.md) · [English](../en/operations.md) · [Español](../es/operations.md)

## Sauvegardes

La page **Sauvegardes** dit où elles vont, ce que chaque endroit en garde et de quand est la plus
récente. Sans destination dans `[backups]`, un propriétaire en choisit une là, sans terminal : un
bucket chez n'importe quel fournisseur S3 (Cloudflare R2, OVHcloud, Scaleway, Backblaze, AWS), son
adresse, l'identifiant de sa clé et la clé. HOSTRIX y écrit d'abord un petit fichier, le relit et
l'efface, puis redémarre avec, quelques secondes. Une phrase secrète est alors affichée, une seule
fois : **gardez-la ailleurs que sur ce serveur** ; avec le bucket, elle suffit à tout ramener sur un
serveur neuf. Les bases, les buckets et les disques des machines y sont copiés aussi. Un bucket
peut recevoir plusieurs serveurs, chacun dans son dossier. *Sauvegarder maintenant* en fait une tout
de suite.

Une sauvegarde contient la base et tous les volumes, chiffrés avec la clé de
`data_dir/secrets/backup.key` (**gardez-en une copie ailleurs** : sans elle, une
sauvegarde est illisible). Elle est envoyée à chaque destination de
`[backups]` (un dossier, un bucket compatible S3), toutes les `every_hours` depuis la dernière, même si HOSTRIX a redémarré entre-temps ;
les `keep` plus récentes sont gardées, ainsi que la dernière de chacun des
`keep_daily` jours, `keep_weekly` semaines et `keep_monthly` mois. Chaque sauvegarde programmée est
restaurée à part juste après sa création, pour prouver qu'elle peut l'être (un
exercice).

```sh
hostrixd --list-backups                     # les sauvegardes, la plus récente d'abord
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --backup-now # une maintenant (hostrixd arrêté), dont la restauration est prouvée
```

Une sauvegarde contient aussi la configuration (`hostrix.toml`) et un manifeste :
chaque fichier avec sa taille et son SHA-256, vérifiés juste après le
déchiffrement, avant toute restauration (un fichier manquant, modifié ou ajouté
arrête la restauration).

Et ce que le serveur est pour les autres : l'autorité de ses nœuds et de ses
régions, son lien avec le serveur global, ses certificats, les adresses internes
et les plugins approuvés. Restauré ailleurs, vos nœuds et vos régions le
reconnaissent et reviennent d'eux-mêmes, si l'adresse qu'ils joignent mène au
nouveau. Un serveur neuf déjà démarré une fois a les siens : ils sont mis de côté
(`….before-<date>`). Les logs ne sont pas gardés ; les applications sont
construites à nouveau depuis leur dépôt. Les bases gérées, les buckets et les
machines ont leurs propres copies (`[copies]`), et partent avec `--move-out`.

Ses clés (`backup.key`, `database.key`, `master.key`) sont nécessaires pour la
lire ailleurs. Avec `[backups] passphrase` (mieux : `HOSTRIX_BACKUPS__PASSPHRASE`,
12 caractères ou plus), elles sont scellées sous cette phrase à côté de chaque
sauvegarde (`<sauvegarde>.keys`, Argon2id et XChaCha20-Poly1305) : un nouveau
serveur n'a besoin que des sauvegardes et de la phrase (**gardez-la loin du
serveur**). Sans elle, copiez d'abord le dossier `data_dir/secrets/` de l'ancien
serveur dans le nouveau ; sinon, hostrixd dit ce qui manque.

Pour changer de serveur, `--move-out` et `HOSTRIX_MOVE_IN` font tout cela en deux
commandes : [Changer de VPS](install.md#changer-de-vps).

Pour restaurer tout le serveur, sur un serveur neuf : tout juste installé, même
déjà démarré et avec son premier compte. Ce qu'il avait est mis de côté
(`db.before-<date>`, `secrets.before-<date>`) ; un serveur qui a des
applications, plusieurs comptes ou des nœuds à lui est refusé.

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --restore-backup hostrix-20261220T030000Z-….hxb
systemctl start hostrixd
```

La configuration de l'ancien serveur est mise de côté dans
`data_dir/restored-hostrix.toml`, pour la comparer à la nouvelle, avec
`hostrix.env` et la clé de la GitHub App (`restored-hostrix.env`,
`restored-github-app.pem`). Une fois
démarré, hostrixd remet chaque application en place : sur un nouveau
serveur, où ce qui a été construit n'est pas là, chaque version est reconstruite
depuis son commit (son dépôt doit être joignable), et les certificats sont
émis de nouveau.

Par ailleurs, la base garde ses propres instantanés (`[database] backup`) ; un
dossier de base vide est restauré depuis eux au démarrage.
`hostrixd --restore <dossier>` en restaure un à la main.

### Les sauvegardes d'une application

Les sauvegardes du serveur contiennent toutes les applications. Celle qui écrit
beaucoup, ou dont les données comptent davantage, peut avoir sa propre
politique : la fréquence, ce qui est gardé, et où.

```sh
hostrix backups shop                       # sa politique, comment ça va, ses sauvegardes
hostrix backups shop policy --every 6 --last 8 --daily 7 --weekly 4 --monthly 12
hostrix backups shop policy --to offsite   # ces destinations seulement ; `all` pour toutes
hostrix backups shop now                   # une maintenant
hostrix backups shop off                   # de nouveau les seules sauvegardes du serveur
```

- La rétention **courte** garde les plus récentes (`--last`), quel que soit leur
  âge ; la **longue** garde la dernière de chaque jour, semaine (dès le lundi)
  et mois, en UTC. Elles s'additionnent ; seules comptent les périodes qui ont
  une sauvegarde : un serveur arrêté un mois ne perd aucune des anciennes.
- Une telle sauvegarde ne contient que les **volumes** de l'application, figés
  pendant leur archivage, chiffrés avec la même clé. Ce que la base de HOSTRIX
  dit d'elle (ses secrets, ses réglages) est dans les sauvegardes du serveur.
- Les destinations sont celles de `[backups]`, par leur nom (`folder`, `bucket`
  et `[[backups.destinations]]`). Les deux sortes de sauvegardes ne se
  suppriment jamais l'une l'autre.
- Celle qui échoue est retentée dans l'heure. L'état du serveur dit quand elle
  est en retard, échouée, ou absente d'une destination.
- Les sauvegardes d'une application supprimée restent sur les destinations,
  jusqu'à ce que quelqu'un les y supprime.

### Restaurer une application, ou un volume

Depuis un téléphone : la page de l'application, *Sauvegardes → Ramener ses
données*, puis le jour. Son rythme et sa durée de garde s'y choisissent aussi.
Ou, pendant que hostrixd tourne, sans toucher à rien d'autre :

```sh
hostrix backups shop restorable                          # ses sauvegardes et celles du serveur
hostrix backups shop restore <nom> --confirm shop        # tous les volumes qu'elle a de shop
hostrix backups shop restore <nom> --volume data --confirm shop
hostrix backups shop                                     # comment ça s'est passé
```

1. La sauvegarde est récupérée, déchiffrée et vérifiée, à part.
2. Ce qui est en place est **d'abord sauvegardé** : si c'est impossible, rien
   n'est changé. Pour revenir en arrière, restaurez cette sauvegarde-là ; son
   nom est donné.
3. Chaque volume est déballé à côté de celui en place, puis échangé d'un coup :
   une restauration interrompue laisse le volume comme il était.
4. Ce qui tourne de l'application (tous ses environnements partagent ses
   volumes) est redémarré, pour monter ce qui est revenu. Ce qui était arrêté le
   reste.

Ce que l'application écrit entre la sauvegarde de l'étape 2 et l'échange est
perdu : arrêtez d'abord ses écritures quand cela compte. Un volume absent de la
sauvegarde reste comme il est. Seuls les volumes reviennent : les réglages et
les secrets sont dans la base, restaurée avec le serveur entier. Il faut le
droit de supprimer l'application.

Sans l'API, hostrixd arrêté, `--into` fait de même, et accepte aussi la
sauvegarde d'une application supprimée depuis :

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --restore-backup app_….hxb --into shop --volume data
systemctl start hostrixd
```

### Restaurations de contrôle

Une sauvegarde est prouvée juste après sa création. Ce qui est conservé est
prouvé à nouveau, car un disque ou un bucket peut l'abîmer plus tard : toutes
les `check_every_hours` heures (une semaine), chaque destination voit une
sauvegarde du serveur et une de chaque application restaurées — la plus récente
jamais vérifiée là, puis chacune à son tour, pour qu'elles le soient toutes.

Cela se passe à part, dans un dossier de `paths.data_dir/backups` supprimé
ensuite : récupérée depuis cette destination, déchiffrée, chaque fichier
vérifié, la base ouverte, les volumes déballés. Rien de la production n'est lu
ni écrit, et l'application n'est **pas** démarrée sur la copie, qui pourrait
écrire à ses clients. Les restaurations s'attendent l'une l'autre, et sont
remises à plus tard quand le disque n'a pas la place.

Une sauvegarde qui ne se restaure pas est une alerte immédiate, et reste
critique dans la santé du serveur jusqu'à ce qu'elle se restaure à nouveau ou ne
soit plus conservée ; la suivante est vérifiée le lendemain. Une destination qui
ne répond pas ne dit rien de la sauvegarde : elle est réessayée une heure après.

```sh
hostrix backups shop check      # la dernière, maintenant
hostrix backups shop            # comment la dernière s'est passée, et en combien de temps
```

### Ce qui peut être perdu, et en combien de temps on revient

Deux objectifs, pour le serveur et les applications qui ne disent rien d'autre :

```toml
[backups]
every_hours = 24
rpo_hours = 30      # au plus 30 heures de données perdues (RPO)
rto_minutes = 20    # au plus 20 minutes pour restaurer (RTO)
```

ou pour une application (`0` : pas d'objectif ; `--as-server` revient à ceux du
serveur) :

```sh
hostrix recovery shop --rpo 6 --rto 10
hostrix recovery          # le serveur et chaque application, mesurés
```

- **Perdu maintenant** : l'âge de la dernière sauvegarde qui contient ses
  données, la sienne ou une du serveur ; tout depuis sa création quand il n'y en
  a pas. **Au pire** : le plus long temps sans sauvegarde sur les 30 derniers
  jours, celles supprimées depuis comprises.
- **Dernière restauration** : le temps qu'a vraiment pris la dernière, volumes
  ramenés ou restauration de contrôle ; celle d'une sauvegarde du serveur quand
  l'application n'a jamais été restaurée seule. Rien n'est estimé : sans
  restauration, ce n'est pas mesuré. Un serveur entier perdu prend en plus le
  temps d'en obtenir un nouveau.

Une perte possible au-delà de l'objectif est critique dans la santé du serveur,
et une sauvegarde est alors faite, selon ce que permet `[healing]` ; une
restauration trop longue est un avertissement. Un objectif demande des
sauvegardes plus fréquentes que lui : toutes les 6 heures au plus pour 8 heures,
car une sauvegarde a l'âge de sa période juste avant la suivante.
`GET /v1/recovery` et le rapport (`hostrix report`) disent la même chose, et le
tableau de bord le montre dans l'onglet *Sauvegardes* de l'application.

## Données endommagées

À chaque démarrage, hostrixd lit chaque page de sa base (sommes de contrôle,
ordre, tailles), vérifie la chaîne de son journal d'audit, et parcourt les
volumes à la recherche de ce qui ne se lit plus. Une base endommagée n'est pas
modifiée : hostrixd s'arrête et dit quoi faire. Un journal d'audit rompu ou des
volumes illisibles déclenchent une alerte critique, et les applications
continuent de tourner.

```sh
hostrixd --check-integrity     # la même vérification, hostrixd arrêté ; sort avec 1 si quelque chose ne va pas
hostrixd --restore-snapshot    # le dernier instantané de la base remis en place ; l'endommagée mise de côté
```

`--restore-snapshot` garde la base endommagée (`data_dir/db.damaged-<date>`),
vérifie celle restaurée, et dit de quand elle date : ce qui a été écrit après
est perdu. Sans instantané sain, restaurez une sauvegarde.

## Le journal d'audit

Chaque changement fait sur le serveur est écrit dans son journal d'audit :
qui (un utilisateur, GitHub, ou une partie de HOSTRIX), quoi (`app.create`,
`secret.revoke`, `github.push`…), sur quoi, depuis quelle adresse, et quand.
Lisez-le avec `hostrix audit` ou `GET /v1/audit` (`?app=` pour une application).

- **Chaîné.** Chaque entrée porte l'empreinte SHA-256 de la précédente : une
  entrée modifiée, supprimée ou ajoutée au milieu rompt la chaîne à partir de
  là, et la vérification la nomme.
- **Copié à part de la base.** Toutes les cinq minutes, à chaque arrêt et
  avec `--backup-now`, les nouvelles entrées sont ajoutées à des fichiers à
  elles, `data_dir/backups/audit/audit-<première entrée>.jsonl` (une entrée
  par ligne, dix mille par fichier, lisibles par hostrixd seul), auxquels on
  ne fait qu'ajouter. Avec `[backups]` configuré, chaque fichier modifié est
  envoyé vers chaque destination, chiffré comme les sauvegardes, à côté
  d'elles et jamais supprimé avec les anciennes.
- **Vérifié contre sa copie** à chaque démarrage, chaque jour, par
  `hostrixd --check-integrity` et par `GET /v1/audit/integrity`. Un journal
  cohérent en lui-même mais qui n'est plus celui qui a été copié (ses
  dernières entrées supprimées, le tout réécrit, une base remise depuis une
  sauvegarde plus ancienne) est trouvé, et une alerte critique dit à partir
  de quelle entrée.
- **Jamais écrasé.** Quand le journal ne continue plus sa copie, hostrixd
  garde la copie entière dans `data_dir/backups/audit-until-<entrée>-<quand>/`
  (la preuve de ce que le journal contenait), écrit `audit.copy.restart` dans
  le journal et commence une nouvelle copie. Cela arrive une fois après la
  restauration d'une base depuis une sauvegarde : les entrées écrites depuis
  cette sauvegarde sont dans la copie mise de côté.
- **Pour chaque changement.** Chaque route de l'API qui change quelque chose
  laisse une entrée quand elle réussit ; la description de l'API le dit pour
  chacune (`x-hostrix-audit` : `always`, `sometimes` ou `never`, avec la
  raison). Si une route oubliait son entrée, hostrixd en écrirait une
  lui-même (`api.change`, avec la route et l'adresse). Un push, une pull
  request ou une release venus de GitHub sont écrits pour chaque application
  concernée (`github.push`…), avec qui a poussé : un déploiement se retrace
  jusqu'à son push.

```sh
hostrixd --audit-copies                # les copies gardées à côté des sauvegardes
hostrixd --fetch-audit-copy <nom>      # l'une d'elles, déchiffrée, dans data_dir/backups/audit-fetched/
```

La copie sur le serveur protège d'une base modifiée ou remplacée ; qui est
root sur le serveur peut changer les deux. La copie envoyée ailleurs est celle
qui lui échappe : envoyez-la vers un bucket qui garde les versions de ce qu'il
reçoit (le fichier en cours est renvoyé à mesure qu'il grandit).

### Un seul endroit pour tous les journaux

```toml
[audit]
forward_url = "https://logs.example.com/hostrix"
authorization_file = "/etc/hostrix/logs.token"   # envoyé comme `Authorization`, s'il en demande un
source = "paris-1"                               # le nom de ce serveur là-bas
```

- **Envoyé à mesure qu'il s'écrit**, dans l'ordre, à une adresse qui prend des lignes
  de JSON (`POST`, `application/x-ndjson`) : Vector, Fluent Bit, Loki à travers l'un
  d'eux, ou un programme à vous. Ce qui était écrit avant part d'abord.
- **Rien ne se perd** : l'avancement ne bouge qu'une fois que l'endroit a répondu 2xx.
  Il est redemandé aussi longtemps qu'il faut, et une alerte le dit après une heure.
  Une entrée peut arriver deux fois après une coupure : `source`, `series` et `seq`
  disent laquelle c'est.
- **Signé** : `X-Hostrix-Signature: ed25519=…` signe le corps tel quel, avec la clé que
  montre `hostrix audit --collection`. Chaque entrée porte aussi son numéro, son
  empreinte et celle d'avant.
- **Les régions** : un serveur qui est dans une région d'un autre lui donne son journal
  avec `[region] audit = true`. C'est non par défaut : qui a fait quoi, et depuis
  quelle adresse, quitte alors ce serveur, peut-être son pays. `hostrix audit --region`
  lit ce qui a été recueilli ; il est envoyé avec le reste, et reste quand la région
  est retirée.
- Ce que donne une région est vérifié entrée par entrée. Un journal qui ne continue
  plus ce qui a été recueilli lève une alerte critique, et il est recueilli à part.

## Ce que porte un serveur

Mesuré sur un serveur de 4 processeurs et 16 Gio (`tools/load.py` : un vrai
hostrixd, de petites applications natives, tous les commits poussés d'un coup) :

| | 100 applications | 1 000 applications |
| --- | ---: | ---: |
| Toutes construites et déployées | 8 s | 76 s |
| Requêtes par seconde à travers le proxy | 34 000 | 37 000 |
| Requêtes perdues pendant qu'une sur dix est redéployée | 0 | 0 |
| Mémoire de hostrixd, au plus | 450 Mio | 700 Mio |
| Toutes répondent après un redémarrage de hostrixd | 6 s | moins d'une minute |

- Ce que prennent vos applications s'y ajoute : leur mémoire est en général la
  première limite, puis leurs constructions.
- Après un redémarrage, les applications repartent plusieurs à la fois, deux
  par processeur : une application lente à démarrer ne retient pas les autres.
- Au-delà de 900 instances environ, élargissez `[proxy] app_port_start` et
  `app_port_end`, ainsi que `[network] service_port_start` et
  `service_port_end` (1 000 ports chacun par défaut) : une version remplacée
  garde son port jusqu'à ce que la nouvelle serve.
- La CI le lance chaque nuit avec cent applications, face à des limites
  (`tools/lib/load.ry`). Sur une machine à vous, jamais celle qui sert :
  `tools/load.py --apps 1000 --out load.json`, puis
  `rythme tools/load_report.ry load.json`.

### Avec des régions

Un serveur global et quatre régions de 25 applications chacune, tous sur une même
machine de 4 processeurs (`tools/load_regions.py`), puis le serveur global et une
région tués pendant que les visiteurs demandent :

| | Mesuré |
| --- | ---: |
| Déploiements par minute, ordonnés par le serveur global | 1 087 |
| Une réponse de l'API globale pendant ce temps, 99 fois sur 100 | moins de 8 ms |
| Requêtes perdues pendant que le serveur global est arrêté | 0 |
| Toutes les applications connues à nouveau, une fois qu'il est revenu | 11 s |
| Une région perdue est signalée | 20 s |
| Requêtes perdues par les autres régions | 0 |
| Mémoire du serveur global, au plus | 136 Mio |

`tools/load_regions.py --out regions.json`, puis
`rythme tools/load_report.ry regions.json`, le refait ; la CI le fait chaque nuit.

## Surveillance et alertes

- `GET /v1/status` (et le tableau de bord) : tout ce qui peut aller mal, vérifié
  chaque minute, avec son type (`fault`) et depuis quand :

  | `fault` | Ce qui est regardé | Avertissement | Critique |
  | --- | --- | --- | --- |
  | `process` | Les instances de chaque version | Il en manque | Aucune ne tourne, ou plantage en boucle |
  | `tcp` | Une instance malade n'accepte pas de connexion | Certaines | Aucune ne va bien |
  | `http` | Une instance malade qui écoute ; la part des requêtes en échec sur 5 minutes (dès 20 requêtes) | Certaines ; 10 % | Aucune ne va bien ; 50 % |
  | `memory` | Le serveur sur 3 minutes ; les instances face à leur limite | 90 % | 95 % (serveur) |
  | `cpu` | Les processeurs sur 10 minutes | 95 % | jamais |
  | `disk` | Le disque des données | 90 % | 95 % |
  | `proxy` | Ses ports répondent ; chaque domaine mène à une instance vivante | | Sinon |
  | `certificate` | Sa fin ; ses fichiers sont sur le serveur | 21 jours, échec, absent | 7 jours |
  | `backup` | Son âge, son dernier essai de restauration ; pour chaque application qui a sa politique, sa dernière sauvegarde | Aucune configurée | En retard, échouée, ne se restaure pas |
  | `corruption` | La base, le journal d'audit, les artefacts en service, relus chaque jour | | Abîmé |
  | `node` | Chaque nœud du cluster | De retour après un incident | Perdu |
- `GET /v1/metrics` : le serveur, processeur, mémoire, disque, réseau.
- Les alertes (un déploiement qui échoue, une application qui plante en boucle,
  un certificat qui expire, une sauvegarde en retard, un disque presque plein,
  un volume au-delà de 90 % de son quota, un budget dépassé…) vont aux canaux
  de `[alerts]` et à ceux ajoutés depuis le tableau de bord : e-mail, Slack,
  Discord, ntfy, Telegram, un webhook signé. `POST /v1/alerts/test` envoie un
  essai à chaque canal.
- **Un canal sans terminal** : page *Alertes*, *Prévenir ailleurs aussi*. Un
  essai part d'abord : un canal qu'il n'atteint pas n'est pas gardé. Rien à
  redémarrer. L'adresse est en `https://` et mène à Internet ; un service chez
  vous se nomme dans `plugins.private_hosts`. Les e-mails partent toujours en
  TLS. Ces canaux sont gardés dans `secrets/alerts.toml`, que lui seul lit, et
  suivent les sauvegardes, chiffrés. Ceux de la configuration se changent
  toujours là-bas.
- **Sur votre téléphone** : dans le tableau de bord, *Mon compte →
  Notifications → Les afficher sur cet appareil*. Sur un iPhone ou un iPad,
  d'abord *Partager → Sur l'écran d'accueil*, puis ouvrez HOSTRIX depuis là ;
  sur Android et sur un ordinateur, le navigateur suffit. Il ne faut ni compte
  Apple ou Google, ni application. Le tableau de bord doit avoir une adresse
  `https://` à lui (`api.public_url`).
  - Chacun choisit, pour chaque appareil : tout, ce qui demande votre
    attention, ou seulement ce qui est critique. On est prévenu de ce qu'on
    peut voir, pas plus : les alertes et les déploiements de ses applications,
    les budgets pour qui voit les factures, et ce qui attend la réponse de qui
    peut la donner.
  - Chaque message est chiffré pour l'appareil (Web Push, RFC 8291) : Apple,
    Google, Mozilla ou Microsoft le transportent sans le lire. Un déploiement
    qui échoue est annoncé sans la raison : un téléphone la montrerait à qui se
    trouve à côté.
  - Un téléphone est perdu ? Terminez sa session (*Mon compte*, depuis un autre
    appareil) : il ne reçoit plus rien. Se déconnecter fait de même, jusqu'à la
    prochaine connexion.
  - `alerts.push = false` les coupe pour tout le monde ; `alerts.push_services`
    ajoute le service d'un autre navigateur. Le serveur n'écrit qu'à ces
    services, en HTTPS.

- **Vos propres alertes**, sur une durée : `[[alerts.thresholds]]` dit une
  mesure qui ne doit pas rester à un niveau un certain temps, sur le serveur
  (`cpu_percent`, `memory_percent`, `disk_percent`), sur chaque application
  (`on = "apps"`) ou sur une seule (`on = "shop"` : `cpu_percent` d'un
  processeur, `memory_mib`, `error_percent`, `p95_ms`) :

  ```toml
  [[alerts.thresholds]]
  name = "cpu-high"
  metric = "cpu_percent"
  above = 90
  for_minutes = 5
  severity = "warning"      # ou critical
  ```

  Elle est vérifiée chaque minute avec le reste, sur les mesures prises toutes
  les 15 secondes : elle tient quand **chaque** mesure des dernières
  `for_minutes` est au niveau ou au-dessus, donc un pic n'alerte jamais. Elle
  est dite une fois quand elle commence à tenir et une fois quand elle ne
  tient plus, aux canaux que sa gravité atteint, apparaît dans
  `GET /v1/status` sous `rule cpu-high` (ou `rule slow: shop`), et ouvre un
  incident. Rien n'est réparé à cause d'elle. Rien n'est dit d'une règle tant
  que les mesures ne couvrent pas ses minutes : après un redémarrage, attendez
  ce temps-là.
- **Un nœud dont on n'a plus de nouvelles** est critique (`node <nom>`), dit
  comme le reste, et ses instances sont relancées ailleurs (voir le cluster).
- **Un rapport à emporter** : `GET /v1/report?days=30` répond, pour chaque
  application que vous pouvez voir, ce qu'elle a utilisé sur la période
  (heures mesurées, processeur, mémoire, requêtes, erreurs, disponibilité,
  p95) et ses incidents, puis les incidents eux-mêmes, ceux du serveur compris
  pour qui voit tout. `format=markdown` répond un texte à lire, `format=csv`
  un tableau pour un tableur (`section=apps`, ou `section=incidents`), les
  deux sous forme de fichier :

  ```sh
  curl -H "Authorization: Bearer $TOKEN" \
    "https://hostrix.example.com/v1/report?days=30&format=csv" -o apps.csv
  ```

  L'usage vient des heures gardées (`[metrics] keep_days`) ; les incidents
  sont ceux que le moniteur a enregistrés, gardés un an.

## Ce qui se répare seul

Ce que la surveillance trouve est réparé dans les limites de `[healing]`
(configuration), en commençant par le moins coûteux, et chaque réparation est
gardée avec sa raison (`GET /v1/repairs`) :

| Ce qui est vu | Ce qui est fait |
| --- | --- |
| Aucune instance, ou il en manque | La version est redémarrée, puis retour arrière |
| Un plantage en boucle | La dernière version qui a fonctionné revient ; s'il n'y en a pas, **quarantaine** |
| Pas de connexion, mauvaises réponses, requêtes en échec | Redémarrage ; retour arrière d'abord si la version a moins d'une heure |
| Un domaine qui ne mène nulle part | Les domaines sont routés de nouveau |
| Un certificat qui se termine, a échoué ou manque | Demandé de nouveau |
| Une sauvegarde en retard ou échouée | Faite maintenant |
| Un disque presque plein | Les anciens artefacts, images et caches de dépôts sont supprimés, **si une personne est d'accord** (ou `mode = "auto"`) |
| Un artefact abîmé | La version est reconstruite depuis son commit, si une personne est d'accord |
| Une base de données abîmée | Son dernier instantané est remis, **si un propriétaire est d'accord** : HOSTRIX redémarre pour cela, ce qui a été écrit depuis l'instantané est perdu, et la base abîmée est gardée à côté (`db.damaged-…`) |

Une application en **quarantaine** reste arrêtée, même après un redémarrage de
HOSTRIX, jusqu'à ce que quelqu'un la déploie, revienne en arrière ou la redémarre
(`POST /v1/apps/:id/restart`). Une application dont une instance fonctionne n'est
jamais mise en quarantaine. Un retour arrière ne passe jamais seul par-dessus une
migration destructive, et il est demandé quand `deployments.auto_rollback` est
désactivé.

## L'historique des incidents

`GET /v1/incidents` liste ce qui a mal tourné (`?app=shop`, `?open=true`), et
`GET /v1/incidents/:id` en raconte un en entier : le nœud et l'application, depuis
quand, le pire atteint, le diagnostic et sa confiance, ce qui était mesuré dans le
quart d'heure d'avant, les 50 dernières lignes de l'application, comment il a
évolué, chaque réparation demandée ou faite, comment il s'est terminé et en combien
de temps. La fin est distinguée : une réparation de HOSTRIX (`repair`), une version
mise en ligne (`deployment`), ou rien de fait (`by_itself`). De retour en moins de
cinq minutes, c'est le même incident. Les incidents sont gardés un an, ou jusqu'à
la suppression de leur application.

### Une page pour tout le monde

Dans *Organisations*, *Pages d'état* fait une page que n'importe qui lit sans compte, à
`/status/<nom>` de l'adresse de HOSTRIX : les applications choisies, comment va chacune, ses 30
derniers jours, ses incidents passés, et ce que vous voulez dire (des travaux à venir, ce qui est
en réparation). Elle est en anglais, en français ou en espagnol selon qui la lit, et dit quand un
incident a eu lieu et sa gravité, jamais ce qui a été vu. « En ligne » est le temps sans incident
critique, tel que HOSTRIX le voit depuis ce serveur : si tout le serveur est en panne, la page
l'est aussi. Avec l'API : `PUT /v1/organizations/:org/status-pages/:page`
`{"apps": [{"app": "shop", "title": "La boutique"}]}`.

## Utilisateurs et sécurité

| Rôle | Peut |
| --- | --- |
| `guest` | Rien par lui-même : seulement ce que permet un rôle donné sur une application ou un environnement |
| `viewer` | Voir les applications, leurs journaux et métriques |
| `billing` | Voir les applications et leurs métriques, pas leurs journaux |
| `developer` | Comme viewer, et créer, configurer et déployer des applications, leurs domaines et secrets ; créer des jetons d'API |
| `operator` | Comme viewer, et déployer, redémarrer, dimensionner, gérer les domaines, et faire tourner le serveur (nœuds, alertes, nettoyages) ; ni les réglages des applications ni leurs secrets |
| `security` | Comme viewer, et gérer les secrets, voir les utilisateurs et les verrouiller, lire le journal d'audit |
| `admin` | Tout sauf les propriétaires : aussi supprimer des applications, gérer les utilisateurs, les organisations, les plugins et qui a accès à quoi |
| `owner` | Tout, propriétaires compris |

`GET /v1/roles` liste chaque rôle avec ses permissions, et chaque permission avec
la ressource et l'action qu'elle concerne. `GET /v1/me` dit ce que vous avez.

### Rôles sur une application ou un environnement

En plus du rôle sur toute l'installation, un rôle peut être donné sur une
application, ou sur un seul de ses environnements (et sur une organisation ou un
projet : voir [Organisations](#organisations)) :

```sh
# developer sur la boutique
curl -X PUT …/v1/apps/shop/access/ana@example.com -d '{"role": "developer"}'
# operator sur son staging seulement
curl -X PUT …/v1/apps/shop/access/ana@example.com \
  -d '{"role": "operator", "environment": "staging"}'
curl …/v1/apps/shop/access                       # qui a quoi ici
curl -X DELETE …/v1/apps/shop/access/ana@example.com?environment=staging
```

- Les rôles s'ajoutent : ce que le rôle sur l'installation permet partout, et
  ce que chaque rôle donné permet là où il est donné. Un `guest` avec
  `developer` sur la boutique travaille sur la boutique et ne voit rien d'autre.
- Un rôle donné sur une chose porte ce qui concerne les applications : voir,
  journaux, métriques, réglages, déploiements, domaines, secrets, suppression,
  accès, et les entrées d'audit de cette application (`GET /v1/audit?app=`). Il
  ne porte jamais les utilisateurs, le serveur (nœuds, alertes) ni les
  propriétaires ; `owner` et `guest` sont des rôles de l'installation
  seulement. Créer une application demande le rôle sur l'installation.
- Sur un environnement, un rôle couvre cet environnement : ses réglages, le
  déployer et le dimensionner, ses bornes, ses domaines. Redémarrer, revenir en
  arrière, le canari et l'autoscaling agissent sur la production. Les journaux,
  les secrets et les réglages de l'application demandent un rôle sur
  l'application.
- L'accès est donné et repris par qui le gère à cet endroit : les admins de
  l'installation, de l'application ou de l'environnement. Personne ne donne
  plus que ce qu'il a. Les deux sont écrits dans le journal d'audit
  (`access.give`, `access.take`) ; les rôles donnés disparaissent avec
  l'application ou l'environnement.
- Les listes montrent ce que vous pouvez voir : applications, état, incidents,
  réparations, événements en direct. Ce qui concerne le serveur lui-même est
  montré à qui voit tout.
- `GET /v1/users/:id/access` dit tout ce qu'un utilisateur peut faire.
- `POST /v1/users/:id/lock` verrouille un utilisateur tout de suite (désactivé,
  sessions terminées) : pour `security` comme pour les admins ; un owner
  seulement par un owner. Le laisser revenir : `PATCH /v1/users/:id`
  `{"disabled": false}`.

### Organisations

Une organisation regroupe des personnes et des projets ; un projet regroupe des
applications. Un rôle donné sur une organisation compte sur toutes ses
applications, un rôle donné sur un projet sur celles du projet.

```sh
curl -X POST …/v1/organizations -d '{"name": "acme", "title": "Acme Corp"}'
curl -X PUT …/v1/organizations/acme/members/ana@example.com -d '{"role": "admin"}'
curl -X POST …/v1/organizations/acme/projects -d '{"name": "web"}'
curl -X POST …/v1/apps -d '{"name": "shop", "organization": "acme", "project": "web"}'
curl -X PUT …/v1/apps/blog/project -d '{"organization": "acme", "project": "web"}'
```

- Une organisation est créée et supprimée par les admins de l'installation
  (`manage_organizations`), qui fixent aussi ses **quotas**
  (`PUT /v1/organizations/:org/quotas`) : le nombre maximal d'applications, de
  projets et de membres (toute personne avec un rôle sur elle ou sur un de ses
  projets), et le nombre maximal d'instances d'un environnement de ses
  applications. Une limite sous ce qui est déjà utilisé ne retire rien : rien
  de plus n'est ajouté. `GET /v1/organizations/:org` montre ce qu'elle utilise.
- Le reste est fait par ses propres admins : son nom pour les personnes, ses
  projets, ses membres, ses invitations. Ses développeurs y créent des projets
  et des applications ; un développeur d'un seul projet crée des applications
  dans ce projet.
- **Membres** : `PUT /v1/organizations/:org/members/:user` donne un rôle sur
  l'organisation, `…/projects/:project/access/:user` sur un projet.
  `DELETE …/members/:user` sort quelqu'un de l'organisation : tout ce qui lui
  y avait été donné disparaît, sur ses projets et ses applications aussi.
- **Invitations** : `POST /v1/organizations/:org/invitations`
  `{"email", "role"}` répond un jeton, montré une seule fois. HOSTRIX n'envoie
  aucun e-mail : transmettez-le. Qui le détient rejoint avec
  `POST /v1/invitations/accept` : connecté avec l'adresse invitée, ou avec
  `name` et `password` pour créer son compte (`guest` de l'installation, membre
  de l'organisation). Il vaut sept jours et sert une fois ; réinviter la même
  adresse le remplace, `DELETE` le retire ; il ne vaut plus rien si qui l'a fait
  ne peut plus donner ce rôle. Un compte créé ainsi n'a pas prouvé son adresse :
  la première fois qu'un fournisseur de connexion s'en porte garant, la personne
  à qui elle appartient prend le compte, et son mot de passe, ses clés et ses
  sessions prennent fin.
- Une application entre dans un projet (`PUT /v1/apps/:id/project`) par qui gère
  son accès et les applications du projet ; `DELETE` l'en sort. Une organisation
  ou un projet qui a des applications n'est pas supprimé.
- Sans rien dans une organisation, la réponse est 403, qu'elle existe ou non.

### Comptes, sessions et protections

- Les mots de passe sont hachés avec Argon2id ; les tentatives de connexion
  sont limitées.
- Une application n'est récupérée d'un dépôt privé avec les droits de la GitHub
  App qu'une fois reliée par qui gère toutes les applications de
  l'installation, ou dans une organisation qui l'utilise déjà. Les autres le sont comme par n'importe qui ; de même pour les sous-modules
  d'autres dépôts.
- Authentification à deux facteurs (TOTP), avec dix codes de secours :
  `POST /v1/me/totp/setup` puis `/v1/me/totp/enable`. Changer le mot de passe,
  le second facteur ou les codes de secours redemande le mot de passe, et un
  code quand la double authentification est active ; les autres sessions se
  terminent quand le mot de passe change ou qu'elle est activée.
- Téléphone **et** codes de secours perdus : un admin la désactive pour
  quelqu'un avec `POST /v1/users/:id/totp/reset` (pour un owner : un autre
  owner). Le seul owner, sur le serveur, hostrixd arrêté :
  `hostrixd --reset-two-factor vous@example.com`. Le mot de passe reste
  demandé.
- Où vous êtes connecté : `GET /v1/me/sessions` et `GET /v1/me/devices`.
  `DELETE` termine une session, ou oublie un appareil et termine ses sessions ;
  `POST /v1/me/sessions/end-others` les termine toutes sauf celle-ci. Une
  connexion depuis un autre appareil est écrite dans le journal d'audit
  (`new_device`).
- Jetons d'API (`POST /v1/tokens`), chacun avec son expiration, révocables, et
  [limités](#programmes-jetons-limités-règles-daccès) si vous le dites.
- Chaque changement est écrit dans un **journal d'audit** chaîné par
  empreintes et copié à part de la base : voir
  [Le journal d'audit](#le-journal-daudit).
- Chaque construction est limitée en processeur, mémoire et processus (un
  cgroup à elle, délégué par systemd à hostrixd) et en écriture (`[builds]`).
- Chaque commande de construction tourne dans un bac à sable (bubblewrap,
  installé avec HOSTRIX) : espaces de noms à elle, un système en lecture seule
  où les données et la configuration de HOSTRIX sont cachées, aucun socket du
  système (Docker, l'agent), aucune capacité, 44 appels système dangereux
  refusés (seccomp), le réseau coupé si `[builds] network = "none"`.
- hostrixd tourne sans aucun privilège ; la base et les secrets sont chiffrés ;
  l'API ne répond que sur `127.0.0.1` par défaut.

### Programmes, jetons limités, règles d'accès

Un **jeton limité** fait moins que son propriétaire : pas plus qu'un rôle, sur
une application, un environnement, une organisation ou un projet, ou les deux.

```sh
hostrix tokens create telephone --role viewer --days 90
hostrix tokens create deploiement --role developer --app shop --env production --days 30
```

Il ne crée aucun autre jeton, et ne fait plus rien une fois disparu ce pour quoi
il a été créé.

Un **compte de service** est un programme qui agit seul : une CI, un script. Il
n'a pas de mot de passe et ne se connecte jamais, ne part pas avec la personne
qui l'a créé, et reçoit des rôles comme une personne, par son adresse.

```sh
hostrix service-accounts create ci --description "Déploie la boutique"
curl -X PUT …/v1/apps/shop/access/ci@services.hostrix.internal -d '{"role": "developer"}'
hostrix service-accounts add-key ci principale   # montrée une fois ; 90 jours, 365 au plus
hostrix service-accounts set ci --disabled true  # ses clés ne font plus rien
```

- Pour remplacer une clé : créez la suivante, mettez-la en place, puis révoquez
  la précédente ; les deux marchent entre-temps. Personne ne donne à un programme
  plus que ce qu'il a ; il n'est jamais propriétaire et ne crée pas de clé.
- **Sans clé.** Un programme dont la CI ou le cloud signe l'identité (OpenID
  Connect) n'a besoin de rien de secret : le compte lui fait confiance, et il
  reçoit une clé d'une heure contre cette preuve. Pour la branche principale
  d'un dépôt sur GitHub :

  ```sh
  hostrix service-accounts trust ci --github acme/shop --branch main
  ```

  puis, dans son workflow :

  ```yaml
  permissions:
    id-token: write
  steps:
    - run: |
        export HOSTRIX_API_URL=https://hostrix.example.com
        export HOSTRIX_API_TOKEN=$(hostrix exchange ci)
        hostrix deploy shop --wait
  ```

  Ailleurs : `--issuer https://gitlab.com --subject 'project_path:acme/shop:*'
  --audience hostrix`, et le jeton de la CI dans `HOSTRIX_ID_TOKEN`. L'émetteur
  est joint en HTTPS, le jeton doit être fait pour cette audience et tenir un
  jour au plus. Le dépôt de quelqu'un d'autre ne prouve rien ici.

Une **règle d'accès** demande à une requête plus qu'un rôle : d'où, à quelles
heures, avec un second facteur, depuis une session tout juste ouverte, ou
jamais. Elle ne fait que refuser ; toutes les règles qui concernent une requête
doivent être respectées.

```sh
# les applications ne se suppriment que depuis le bureau, qui que ce soit
hostrix access-rules set bureau --to-do delete_apps --network 203.0.113.0/24
# les administrateurs ont un second facteur
hostrix access-rules set second --of admin --two-factor
# les programmes ne travaillent sur la boutique que la journée
hostrix access-rules set journee --kind service --app shop \
  --from 08:00 --to 19:00 --days mon,tue,wed,thu,fri --zone Europe/Paris
# changer les utilisateurs demande de s'être connecté il y a moins de 15 minutes
hostrix access-rules set recent --to-do manage_users --session-minutes 15
hostrix access-rules enable bureau --off          # suspendue, toujours écrite
```

- Sans un mot sur qui ou quoi elle concerne, une règle concerne tout le monde et
  tout. Un refus dit le nom de la règle et ce qu'elle demande. Une connexion
  déjà ouverte est revérifiée au fil du temps.
- Une règle qui refuserait à celui qui l'écrit de la changer ensuite n'est pas
  acceptée. Une règle qui concerne les propriétaires (celle qui ne nomme aucun
  rôle en est une) est écrite par un propriétaire.
- **Enfermé dehors quand même** (une adresse qui a changé) ? Sur le serveur,
  hostrixd arrêté : `hostrixd --suspend-access-rules` suspend toutes les règles ;
  elles restent écrites.
- L'adresse est celle du visiteur quand HOSTRIX publie l'API lui-même, ou quand un
  autre proxy le fait, avec `api.trust_proxy = true`.

### Les clés du serveur

```sh
hostrix keys                     # ce que chacune protège, son empreinte, son âge
hostrix keys rotate secrets      # une nouvelle clé maîtresse : rien ne s'arrête, aucun secret ne change
hostrix keys rotate identities   # ce qui signe qui entre dans les applications protégées
hostrix keys rotate nodes        # l'autorité des nœuds et des régions
hostrix keys forget --yes        # les clés maîtresses remplacées, tout de suite
```

Elles sont aussi sur la page Utilisateurs. Une valeur ne se montre jamais :
seulement le début d'un SHA-256, pour comparer une copie gardée ailleurs avec ce
qui sert.

- **`secrets`**, la clé maîtresse, enveloppe la clé de chaque secret, de chaque
  bucket et de chaque base de données. La remplacer les enveloppe toutes de
  nouveau. `[keys] rotate_secrets_days` le fait tout seul. Si vous gardez une
  copie de `secrets/master.key`, refaites-la ; `<sauvegarde>.keys` a toujours les
  bonnes.
- **La précédente est gardée** pendant `keep_retired_days`, pour les sauvegardes
  faites avec elle : ce qu'une restauration ramène est enveloppé avec la clé du
  moment au démarrage. Si elle a fuité, `hostrix keys forget --yes` l'efface : les
  secrets de ces sauvegardes ne s'ouvrent plus.
- **`identities`** signe qui entre dans les
  [applications réservées aux leurs](apps.md#réservée-aux-siens). Remplacée,
  ceux qui sont à l'intérieur repassent par HOSTRIX, tout de suite.
- **`nodes`** est l'autorité qui signe les certificats des nœuds et des régions.
  Un certificat est remplacé tout seul, par la connexion, un mois avant sa fin ;
  l'autorité aussi, un an avant (elle dure dix ans). La remplacer ne laisse
  personne dehors : les deux sont reconnues jusqu'à ce que chaque nœud et chaque
  région ait son certificat suivant, tout de suite pour ceux qui sont connectés.
  `hostrix keys` dit qui est attendu ; `hostrix keys rotate nodes --leave` termine
  sans eux, à révoquer et à enregistrer de nouveau. Si sa clé a fuité, faites-le :
  la première n'est plus reconnue. Un nœud ou une région plus ancien que cette
  version est attendu jusqu'à sa mise à jour.
- **`database` et `backups`** sont faites une fois : elles sont listées, pas
  remplacées.

Une clé maîtresse qui a fuité **avec** une copie de la base de données révèle les
secrets de ce jour-là : remplacez aussi les secrets eux-mêmes.

### Ce qui tourne : bibliothèques, vulnérabilités, provenance

À chaque build, HOSTRIX garde la liste des bibliothèques que nomment ses fichiers
de verrouillage : `package-lock.json`, `pnpm-lock.yaml`, `yarn.lock`, `Cargo.lock`,
`go.mod`, `requirements.txt` (les versions fixées par `==`), `poetry.lock`,
`uv.lock` et `Pipfile.lock`. Les paquets du système d'une image n'y sont pas.

```sh
hostrix vulnerabilities                       # combien chaque application en a
hostrix vulnerabilities shop                  # celles de ce qu'elle fait tourner, les pires d'abord
hostrix vulnerabilities look shop             # les chercher maintenant
hostrix vulnerabilities accept shop CVE-2021-44906 --reason "jamais atteinte" --days 30
hostrix sbom shop > shop.cdx.json             # de quoi est fait le build en production
hostrix provenance shop > shop.intoto.json    # ce qui l'a fait, signé
hostrix provenance --key                      # la clé publique qui le vérifie
```

- **Personne n'est interrogé par défaut** : `[security] vulnerabilities = "osv"`
  interroge [osv.dev](https://osv.dev) chaque nuit et après chaque déploiement, sur
  ce qui tourne maintenant et pas seulement sur ce qui est construit. Les noms et
  les versions des bibliothèques quittent le serveur, rien d'autre.
  Se choisit aussi depuis la page *Vulnérabilités* d'une application, par qui gère le serveur.
- **Chacune est annoncée une fois** par application, à partir de `alert_from`, avec
  la version qui la corrige. Une application qui a la même dans une autre version
  de la bibliothèque n'est pas prévenue de nouveau.
- **Acceptée**, pour une raison et un an au plus, elle n'est ni annoncée ni
  comptée ; elle l'est de nouveau quand c'est fini. Le journal d'audit garde qui
  l'a acceptée.
- Quand osv.dev ne répond pas, ce qui était connu reste, et la nuit suivante
  redemande. Aucun déploiement ne l'attend ni n'échoue à cause de lui.
- **Le SBOM** est un document CycloneDX 1.6. **La provenance** est une déclaration
  SLSA 1.0 (le dépôt, le commit, le SHA-256 de l'artefact, les heures) dans une
  enveloppe DSSE, signée en Ed25519 avec une clé qui vit avec les secrets du
  serveur. Elle dit ce que ce serveur a fait : qui tient le serveur pourrait
  signer n'importe quoi.
- Un build fait avant cette version n'a pas de liste jusqu'au suivant.

### Ce que l'installation exige d'elle-même

```toml
[compliance]
second_factor = ["owner", "admin"]   # leurs personnes ont besoin d'un second facteur
token_days = 180                     # aucun jeton, aucune clé de programme plus vieux
backup_hours = 48                    # ce qui tourne a une sauvegarde de moins que cela
vulnerabilities = "high"             # celles notées ainsi ou pire sont corrigées ou acceptées…
fix_days = 30                        # …en autant de jours
block = true                         # et un build n'en apporte aucune
audit_forwarded = true               # le journal d'audit est envoyé ailleurs
```

- `hostrix compliance` vérifie chaque règle maintenant, et nomme qui ou quoi ne la
  respecte pas ; il sort avec 1 quand une règle ne l'est pas. La page Utilisateurs le
  montre aussi. Une règle qui n'est pas écrite n'est pas exigée.
- **Chaque nuit**, ce qui a changé est annoncé par une alerte et écrit dans le journal
  d'audit (`compliance.failing`, `compliance.ok`, `compliance.unknown`) : de quoi
  montrer à un auditeur.
- **Ce qui n'est pas connu est dit tel** : qui se connecte chez un fournisseur y a
  peut-être un second facteur ; HOSTRIX ne le voit pas.
- **`block`** refuse, avant de le construire, ce qui apporterait une vulnérabilité de
  cette note ou en garderait une au-delà de `fix_days` ; une qui tourne déjà garde son
  délai pour être corrigée, afin qu'un autre correctif puisse partir. Un retour en
  arrière n'est jamais refusé. Quand osv.dev ne répond pas en 20 secondes, le build
  continue, et la nuit suivante regarde.
- C'est une aide à suivre vos propres règles, pas une certification (ISO 27001,
  SOC 2…).

### Ce qui est inhabituel

HOSTRIX lit le journal d'audit au fil de l'eau et annonce ce que les personnes et les
programmes ne font jamais ; `hostrix anomalies` et la page Utilisateurs le montrent :

| Quoi | Quand |
| --- | --- |
| Des mots de passe sont essayés | cinq comptes essayés depuis une adresse en 15 minutes |
| Un mot de passe peut-être deviné | une connexion après cinq échecs depuis là en 30 minutes |
| Une connexion depuis un nouvel endroit | un autre réseau et un appareil jamais vu, une fois que la personne s'est connectée cinq fois |
| Une connexion à une heure inhabituelle | un appareil jamais vu, à une heure où la personne ne se connecte jamais, après 30 connexions ; montré, pas annoncé |
| Un compte peut-être en d'autres mains | un nouveau jeton, programme, règle d'accès ou mot de passe moins d'une heure après l'une des deux connexions ci-dessus |
| Beaucoup de choses supprimées | dix en dix minutes par la même personne |
| Un programme fait quelque chose de nouveau | un genre de chose qu'il n'a jamais touché, après 30 actions sur une semaine |

- Chacune nomme les entrées du journal d'audit où elle a été lue. Aucun modèle ne
  devine : les règles sont celles-ci.
- **Rien n'est arrêté** : une alerte part, et quelqu'un dit que c'était prévu (`hostrix
  anomalies --expected 12`), ou agit. La même chose n'est pas annoncée deux fois dans la
  journée. Ce qui est critique ouvre un [incident de sécurité](#un-incident-de-sécurité).
- Rien ne quitte le serveur. `[security] anomalies = false` l'éteint.

### Un incident de sécurité

Ce qui est critique ci-dessus en ouvre un, et la suite sur le même compte s'y ajoute ;
on en ouvre un à la main aussi : `hostrix security-incidents open "un portable perdu"
--account ada@example.com`. La page Utilisateurs montre ceux qui ne sont pas terminés.

- **Ce qui pourrait le contenir est proposé** : déconnecter le compte partout, révoquer
  ses jetons, le bloquer. Chaque mesure dit pourquoi, ce qu'elle interrompt et comment en
  revenir.
- **Quelqu'un l'autorise** : `hostrix security-incidents approve 1 2`, ou `refuse`. Il
  faut le droit de bloquer les utilisateurs ; un propriétaire n'est contenu que par un
  propriétaire, et personne ne répond pour son propre compte. Le dernier propriétaire
  n'est jamais bloqué.
- **Vérifié de nouveau à ce moment** : une réponse vaut 24 heures ; plus tard, la mesure
  est proposée de nouveau. S'il n'y a plus rien à faire, rien n'est fait, et c'est dit.
- `undo` rend un compte bloqué, pour qui gère les utilisateurs.
- `hostrix security-incidents close 1 "un mot de passe utilisé ailleurs"` dit ce que
  c'était. L'incident, son déroulé et chaque réponse restent, dans le journal d'audit
  aussi.

### Se connecter avec un fournisseur

On peut se connecter avec le compte qu'on a ailleurs (Google, GitLab, Keycloak,
Microsoft Entra… : tout fournisseur OpenID Connect ; GitHub n'en est pas un).

Depuis le tableau de bord, par qui est propriétaire : page **Utilisateurs** → *Se
connecter sans mot de passe*. Choisissez le fournisseur, donnez-lui l'adresse de retour
affichée, puis entrez ici l'identifiant et le secret qu'il donne. HOSTRIX l'essaie avant
de le garder ; il compte aussitôt, sans redémarrer.

Ou dans la configuration, qui passe avant :

1. Chez le fournisseur, déclarez une application web dont l'adresse de redirection
   est `api.public_url` suivie de `/` : `https://hostrix.example.com/`.
2. Dans `hostrix.toml` :

   ```toml
   [oidc]
   issuer = "https://accounts.google.com"
   name = "Google"
   client_id = "…"
   ```

   et son secret dans `/etc/hostrix/hostrix.env` :
   `HOSTRIX_OIDC__CLIENT_SECRET=…`. Redémarrez hostrixd.
3. Le tableau de bord affiche « Se connecter avec Google ».

- **Le compte doit exister**, avec l'adresse que la personne a chez le
  fournisseur : personne n'en obtient un en se connectant. La première connexion
  le lie à cette personne ; ensuite c'est elle, quelle que soit son adresse.
- L'adresse doit être de celles que le fournisseur dit avoir vérifiées. Microsoft
  Entra ne le dit pas : `trust_unverified_email = true`, avec l'émetteur de votre
  propre locataire seulement.
- La double authentification, quand le compte l'a, reste demandée. Le mot de passe
  marche toujours, et reste demandé pour changer ce qui protège le compte.
- Un compte lié à la mauvaise personne, ou donné à quelqu'un d'autre :
  `DELETE /v1/users/:id/identity` (un admin) le délie et termine ses sessions.
- Qui quitte le fournisseur garde ici son mot de passe et ses sessions ouvertes :
  désactivez aussi son compte.

## Plugins

Un plugin externe est un programme écrit par quelqu'un d'autre, qui porte les
alertes là où HOSTRIX ne sait pas aller. (E-mail, Slack, Discord et webhooks
sont intégrés : `hostrix plugins` liste tout ce qui l'est.) On lui fait
confiance le moins possible :

- **signé** : seulement par les éditeurs nommés dans `[[plugins.publishers]]`,
  chacun pour les plugins qui y sont nommés. On n'en ajoute que dans ce
  fichier ;
- **approuvé** : un administrateur lit ce qu'il demande, et approuve cela. Une
  version qui demande plus doit être approuvée de nouveau ;
- **enfermé** : chaque alerte le lance à neuf, dans un bac à sable (bubblewrap)
  sans réseau ni aucun fichier du serveur, sa mémoire, son processeur et son
  temps limités, rien n'étant gardé d'une fois à l'autre. Sans bac à sable, il
  ne tourne pas ;
- **sans les secrets** : il demande ses requêtes HTTPS à hostrixd, qui les fait,
  seulement vers les hôtes approuvés, et y met lui-même les secrets.

### En installer un

D'un éditeur qui a une `url`, `hostrix plugins available` et `hostrix plugins
bring ntfy` font la copie de l'étape 2 ([comment publier](services.md#en-publier-un)).

1. Dans `hostrix.toml`, puis redémarrez hostrixd :

   ```toml
   [plugins]
   enabled = true

   [[plugins.publishers]]
   name = "acme"
   keys = ["<la clé publique que l'éditeur publie>"]
   plugins = ["ntfy"]

   [plugins.given.ntfy]
   settings = { topic = "alertes" }
   hosts = { server = "ntfy.example.org" }

   [[alerts.channels]]
   name = "telephone"
   kind = "plugin"
   plugin = "ntfy"
   ```

   et le secret dans `/etc/hostrix/hostrix.env` :
   `HOSTRIX_PLUGINS__GIVEN__NTFY__SECRETS__TOKEN=…`
2. Le paquet, sur le serveur :

   ```sh
   sudo install -o hostrix -g hostrix -m 0600 ntfy-1.0.0.hostrix-plugin \
     /var/lib/hostrix/plugins/incoming/
   ```
3. Depuis votre ordinateur, lisez ce qu'il pourra faire, puis approuvez-le :

   ```sh
   hostrix plugins install ntfy                      # n'installe encore rien
   hostrix plugins install ntfy --accept <empreinte>
   ```

Une nouvelle version suit le même chemin ; la précédente tourne jusqu'à son
approbation. `admin` et `owner` installent, activent, suppriment et révoquent ;
`operator` peut aussi en arrêter un (`hostrix plugins disable`). Tout est dans
le journal d'audit.

| État | Ce que cela veut dire | Que faire |
| --- | --- | --- |
| `enabled` | Il tourne | |
| `disabled` | Quelqu'un l'a arrêté | `hostrix plugins enable` |
| `incomplete` | Il manque un réglage, un secret ou un hôte dans `[plugins.given]` | L'ajouter, redémarrer hostrixd |
| `changed` | Ce qu'il peut faire n'est plus ce qui a été approuvé, ou son éditeur n'a plus la confiance | Le relire et l'approuver de nouveau |
| `damaged` | Son paquet a disparu, ou n'est pas celui qui a été signé | Le supprimer, le réinstaller |
| `revoked` | Sa clé, son nom ou sa version est révoqué | Le supprimer |

Une clé qui a fuité : `hostrix plugins revoke key:<clé publique> --reason "…"
--confirm key:<clé publique>`, tout de suite, puis retirez-la de `publishers` :
un serveur reconstruit depuis une sauvegarde n'a aucun plugin approuvé, ni
aucune révocation.

### Ce que donne une approbation

- **Ce que le plugin lit va aux hôtes approuvés** : titres, messages, noms
  d'applications, extraits d'erreurs.
- Un hôte approuvé reçoit le secret et peut le renvoyer : HOSTRIX le cache dans
  ce que lit le plugin, mais pas s'il revient écrit autrement.
- Un plugin peut dire qu'il a fini sans rien avoir envoyé : gardez un canal
  intégré pour ce qui est critique.
- Certains systèmes refusent à bubblewrap ses espaces de noms (AppArmor, sur
  Ubuntu) : `hostrix plugins` et `hostrixd --doctor` disent alors pourquoi
  aucun plugin ne tourne.

### En écrire un

Dans n'importe quel langage : un dossier avec `plugin.json` et ses fichiers. Un
exemple complet, en Python, est dans
[`examples/plugins/ntfy`](../../examples/plugins/ntfy).

```sh
hostrix plugin key acme.key                        # une fois ; gardez-la secrète
hostrix plugin try ntfy --setting topic=alertes    # ici, sans son bac à sable
PLUGIN_KEY=$(cat acme.key) hostrix plugin pack ntfy
hostrix plugin read ntfy-1.0.0.hostrix-plugin --key <clé publique>
```

Il lit une ligne de JSON sur son entrée et en écrit une pour chaque chose qu'il
demande :

| Qui | Ligne | Sens |
| --- | --- | --- |
| hostrixd | `{"hostrix":1,"op":"trial","settings":{…}}` | À l'installation : répondre `done`, ne rien demander |
| hostrixd | `{"hostrix":1,"op":"notify","settings":{…},"notification":{"at","severity","title","message","app","server"}}` | Une alerte ; `severity` : `info`, `warning` ou `critical` |
| plugin | `{"op":"https","method","host","path","headers","body"}` | Une requête vers un hôte de son manifeste, écrit comme là |
| hostrixd | `{"op":"answer","status","headers","body","cut"}` ou `{"op":"answer","error":{"code","message"}}` | Ce qu'elle a donné |
| plugin | `{"op":"done"}` ou `{"op":"failed","message"}` | La fin |

- Permissions : `alerts` (nécessaire à un canal), `https` (hôtes et méthodes),
  `secrets` (pour quel hôte, et où : `header`, `path`, `json` ou `form`), et
  `system` pour un programme qui a besoin de `/usr`, comme Python. Un programme
  lié statiquement n'a besoin de rien.
- Limites : 16 fichiers et 64 Mio, 5 requêtes de 10 s et 128 Kio, HTTPS sur le
  port 443, un demi-processeur, 128 processus. Il n'écrit que dans `/tmp`
  (16 Mio).
- Un hôte écrit `$server` est donné par qui l'installe.

## Pare-feu

`[firewall] enabled = true` (ou `HOSTRIX_FIREWALL=1` à l'installation), puis
`systemctl reload hostrix-agent`. L'agent écrit la table nftables
`inet hostrix`, remplacée d'un bloc en une transaction (les tables de Docker et
les vôtres ne sont pas touchées) :

- tout ce qui entre est refusé, sauf SSH, les ports 80 et 443, `open_tcp` et
  `open_udp` ; les réponses, la boucle locale, `trusted_interfaces`, ce dont
  IPv4 et IPv6 ont besoin (erreurs ICMP, découverte des voisins, DHCP) passent ;
- chaque adresse peut ouvrir `ssh_connections_per_minute` connexions SSH par
  minute ;
- une adresse qui échoue à se connecter `ban_after_failures` fois en
  `failure_window_secs` (lu dans le journal du serveur SSH) est bannie
  `ban_secs`, deux fois plus longtemps à chaque récidive, jusqu'à
  `max_ban_secs` ; les bannissements survivent aux redémarrages ; les réseaux
  `trusted` ne sont jamais bannis ;
- les applications et les constructions n'interrogent pas l'hébergeur sur ce
  serveur (`169.254.169.254`, en HTTP) : chez certains, il répond des clés.
  `cloud_metadata = true` les laisse faire.

```sh
hostrix-agent --print-firewall          # les règles qu'il appliquerait ; rien n'est appliqué
hostrix-agent --unban 203.0.113.5       # lève un bannissement ; puis systemctl reload hostrix-agent
nft list table inet hostrix             # les règles en place
```

Mettez votre propre adresse dans `trusted` avant de l'activer, et vérifiez que
`ssh_ports` contient le port d'écoute de votre serveur SSH.

Un changement de règles ne laisse jamais le serveur dans un état pire. Le noyau
vérifie les nouvelles règles avant que rien ne change ; elles sont appliquées en
une transaction (toutes, ou aucune) ; la table est relue ; et si elle ne contient
pas ce qu'elle doit, les règles précédentes sont remises. Avec
`[firewall] confirm_secs = 120`, un rechargement qui change ce qui entre attend
en plus d'être confirmé pendant ce délai :

```sh
systemctl reload hostrix-agent          # les nouvelles règles sont en place, et attendent
hostrix-agent --confirm-firewall        # depuis une NOUVELLE connexion SSH : gardées
```

Personne ne confirme (vous vous êtes enfermé dehors) : les règles précédentes
reviennent toutes seules, et l'agent continue avec la configuration précédente
jusqu'au prochain rechargement. Le démarrage du serveur n'attend jamais.

### Applications cloisonnées

Par défaut chaque application apprend où se trouvent toutes les autres, et peut
s'y connecter. Avec `[network] between_apps = "restricted"` une application
atteint ses propres instances et les applications qu'on lui a **données**, rien
d'autre :

```toml
[network]
between_apps = "restricted"
[firewall]
enabled = true                 # l'agent écrit les règles
[deployments]
native_isolation = "systemd"   # chaque application a son propre utilisateur Linux
```

puis `systemctl reload hostrix-agent` et `systemctl restart hostrixd`.

```sh
# shop peut atteindre api (dans un seul sens). Il faut gérer les deux applications.
curl -X PUT -H "Authorization: Bearer $TOKEN" https://…/v1/apps/shop/network/reaches/api
curl -H "Authorization: Bearer $TOKEN" https://…/v1/apps/shop/network
# repris, d'un côté ou de l'autre
curl -X DELETE -H "Authorization: Bearer $TOKEN" https://…/v1/apps/shop/network/reaches/api
curl -X DELETE -H "Authorization: Bearer $TOKEN" https://…/v1/apps/api/network/reached-by/shop
nft list table inet hostrix_apps        # les règles en place
```

- **Ce qu'une application apprend** : `HOSTRIX_SERVICE_<NOM>` seulement pour
  elle-même et ce qu'on lui a donné, au prochain démarrage de ses instances.
- **Ce que le noyau refuse** : l'agent tient une seconde table,
  `inet hostrix_apps`, pour les ports des instances et les ports de service
  (`proxy.app_port_*`, `network.service_port_*`) et aucun autre. hostrixd et
  root les atteignent tous ; une application, reconnue à l'utilisateur Linux de
  ses instances, atteint ses propres instances et les ports de service qu'on
  lui a donnés ; un conteneur, reconnu à son adresse, les ports de service
  donnés à son application ; tout le reste est refusé aussitôt. Un lien donné
  ou repris est appliqué dans la seconde, sans redémarrer d'instance ni couper
  de connexion.
- **Les conteneurs** rejoignent le réseau `hostrix-apart`, où ils ne
  s'atteignent pas directement. Ceux qui tournent déjà restent sur `hostrix`
  jusqu'à leur prochaine version.
- **Les changements sont sûrs** : vérifiés, une transaction, relus, ce qui
  répondait avant doit encore répondre, sinon les règles précédentes sont
  remises. L'agent garde ce qui a été demandé en dernier et l'applique de
  nouveau au démarrage du serveur, avant les applications.
- Chaque changement est dans le journal d'audit (`app.network.allow`,
  `app.network.deny`). `enforced: false` dans `GET /v1/apps/:id/network` dit
  que l'agent ne fait pas refuser le reste par le noyau (pare-feu coupé, agent
  arrêté) : seul ce que chaque application apprend diffère alors, et `pending`
  dit pourquoi.

Ce que cela ne fait pas : avec `native_isolation = "process"` les applications
natives tournent sous l'utilisateur de hostrixd et rien ne les distingue ; les
applications des autres nœuds d'une grappe ne sont pas cloisonnées ; un
conteneur redémarré par son moteur peut changer d'adresse, et n'atteint alors
plus rien des autres jusqu'à sa prochaine version. `NFTSet=` (systemd 255 et
suivants) met l'utilisateur d'une instance dans son ensemble avant qu'elle
démarre ; sur un systemd plus ancien l'agent le fait juste après, et une
connexion ouverte au tout premier instant peut être refusée une fois.

## Mises à jour

```sh
hostrix-agent --check-update            # une version plus récente est-elle sortie ?
hostrix-agent --update                  # sauvegarde, met à jour les nœuds, l'installe
hostrix updates                         # de partout : comment s'est passée la dernière
```

Une mise à jour suit cet ordre ; ce qui échoue avant la dernière étape laisse le
serveur tel qu'il est :

1. **Ce qu'elle est.** L'agent lit la `VERSION` de la dernière version
   (`[updates] url`), puis `RELEASE` et sa **signature**, `RELEASE.sig`, vérifiée
   avec `[updates] public_keys` ; l'archive est vérifiée avec `RELEASE`. Une
   version vers laquelle celle-ci ne va pas directement est refusée, en nommant
   celle à installer d'abord.
2. **Les nouveaux programmes sont essayés** à part : leur version, la
   configuration lue par le nouveau hostrixd.
3. **Le serveur est sauvegardé**, vers les destinations de `[backups]` ; sans
   destination, dans un instantané gardé sur le serveur.
4. **Les nœuds du cluster sont mis à jour, un par un** : écarté du placement,
   chacun reçoit le programme par sa propre connexion, est attendu avec ses
   instances, puis repris. Le premier qui ne revient pas dans
   `node_timeout_secs` arrête la mise à jour. Les instances d'un nœud
   redémarrent avec lui : celles d'une application répartie sur plusieurs nœuds
   répondent pendant ce temps.
5. **Ce serveur** : ce qui est installé est gardé dans
   `/var/lib/hostrix-agent/previous`, les fichiers remplacés par renommage,
   hostrixd redémarré. Les ports 80 et 443 restent ouverts pendant ce temps
   (`hostrixd.socket`) : un client attend un instant, aucun n'est refusé. Si le
   nouveau hostrixd ne répond pas avec sa nouvelle version dans
   `health_timeout_secs`, la version précédente est remise.

**Les applications** en conteneur, et les natives avec
`native_isolation = "systemd"`, continuent pendant ce temps : le nouveau
hostrixd les reprend telles quelles. Seules celles qu'il ferait autrement
aujourd'hui (leurs limites, leur isolation) repartent. Avec `"process"`, les
applications natives s'arrêtent et repartent avec hostrixd : un visiteur les
attend jusqu'à dix secondes, puis est invité à revenir.

**Ce qui ne va pas ensemble est bloqué avant tout changement** : un nœud avec
lequel la nouvelle version ne parlerait plus (absent, ou trop ancien pour se
mettre à jour seul) doit d'abord être mis à jour à la main ou révoqué. Un nœud
absent avec lequel elle parle encore est laissé tel quel, et c'est dit ; la mise
à jour suivante le prendra.

**Un nœud** vérifie lui-même la signature, avec les clés données dans son
inscription (ou `--release-keys`) : le Control Plane ne peut rien lui faire
exécuter d'autre. Le nouveau programme est gardé dans `<data-dir>/software` et
lancé par celui qui est installé ; si le Control Plane ne l'accueille pas dans
`--trial-secs` (240), ou s'il ne démarre pas trois fois, le précédent tourne de
nouveau. Un nœud inscrit avant que `public_keys` soit donné a besoin de
`HOSTRIX_NODE_RELEASE_KEYS=<clé>` dans `/etc/hostrix/node.env`.

Un cluster n'a qu'une architecture : ce que ce serveur compile est ce que les
nœuds lancent. Un nœud d'une autre (ARM64 à côté de x86_64) est refusé, avec la
raison.

Avec `[updates] auto = true`, l'agent fait tout cela toutes les
`check_every_hours` ; il faut alors `public_keys`. À la main, sans aucune clé,
`--allow-unsigned` installe une version que personne n'a signée, et laisse les
nœuds ; quand hostrixd ne tourne plus, `--alone` saute la sauvegarde et les
nœuds.

Le retour arrière reste possible après une migration de la base : les
changements d'une nouvelle version ne font qu'ajouter (tables, colonnes), et la
précédente tourne à côté ; ce qui retire vient dans une version ultérieure
(`migrations/README.md`).

### La clé des versions

```sh
hostrix-agent --new-release-key release.key   # affiche la clé publique
RELEASE_KEY=$(cat release.key) hostrix-agent --describe-release dist
```

La clé privée signe, et reste loin des serveurs ; ils ne connaissent que la
publique. `scripts/package.sh` écrit `RELEASE`, et le signe quand `RELEASE_KEY`
contient la clé. La CI l'a dans le secret du dépôt de ce nom, et signe dans une tâche
qui ne lance aucun programme tout juste construit (`scripts/sign-release.sh`) : le
code des dépendances ne tourne jamais à côté de la clé. Un seul
`RELEASE` décrit les archives des deux architectures : `--describe-release` prend
toutes celles du dossier. Pour changer
de clé, mettez les deux clés publiques sur les serveurs, signez avec la nouvelle,
puis retirez l'ancienne.

## Versions

HOSTRIX n'est pas un logiciel libre (`LICENSE`) : ses versions ne sont publiées que
sur décision de son auteur.
`hostrixd --version` et `hostrix-agent --version` disent laquelle tourne. La CI
construit et teste les archives de chaque version (`hostrix-linux-x86_64.tar.gz` et
`hostrix-linux-aarch64.tar.gz`, chacune sur une machine de son architecture ;
son `SHA256SUMS` et `VERSION`, ses notes dans `CHANGELOG.md`) et la garde comme
artefact de son exécution. Elle ne la publie comme release du dépôt que
si `PUBLISH_RELEASES` vaut `true`, comme variable du dépôt ou comme secret (la
variable passe d'abord).
Elle doit alors remplir les conditions de `tools/release_check.ry` : plus récente
que la dernière, ses notes complètes, toutes les tâches de sa version faites dans
`ROADMAP.md`, la dernière nuit au vert, ses fichiers signés par une clé que l'installateur
donne aux serveurs (`public_keys` de `config/hostrix.example.toml`). Le résumé de chaque
exécution dit celles qui manquent.

Pour installer une archive précise, donnez-la à l'installateur (`HOSTRIX_ARCHIVE=/chemin/hostrix-linux-x86_64.tar.gz`) ;
pour mettre à jour depuis un dossier à vous, `[updates] url = "file:///srv/hostrix-releases"`.

Une base laissée par une version publiée s'ouvre avec les suivantes : la CI ouvre celle
de chacune d'elles, sur place puis depuis sa sauvegarde, et compare tout ce que
l'API en disait.

## Dépannage

Commencez par le docteur. Il examine le serveur et dit ce qui ne va pas, avec
ce qu'il faut faire :

```sh
hostrixd --doctor            # ajoutez --json pour un programme ; sort avec 1 s'il y a un problème
```

| Il regarde | Et dit |
| --- | --- |
| `configuration` | Le fichier est valide ; il contient des secrets et tout le monde peut le lire ; pas d'adresse publique ; pas de canal d'alerte ; la clé de la GitHub App |
| `permissions` | À qui appartient le dossier des données, qui peut y écrire ; si d'autres utilisateurs atteignent les clés |
| `systemd` | Sa version ; si `hostrixd` et `hostrix-agent` tournent et démarrent avec le serveur |
| `ports` | L'API, HTTP, HTTPS et le cluster : ils répondent quand hostrixd tourne, sont libres quand il est arrêté, ou pris par un autre programme |
| `docker` | Si le moteur répond sur son socket, et si une application en a besoin |
| `storage` | Le disque des données (avertissement à partir de 90 % utilisés, problème à partir de 95 %) ; si on peut y écrire |
| `database` | Elle s'ouvre avec sa clé et ses pages sont saines |
| `certificates` | Ceux qui finissent dans les 21 jours, sont finis, ont échoué ou manquent |
| `backups` | Une destination est configurée ; l'âge de la dernière dans le dossier ; si les clés sont gardées à côté |
| `agents` | `hostrix-agent` répond ; chaque nœud du cluster et quand il a donné des nouvelles |
| `versions` | hostrixd, le noyau, nftables, git |

Il fonctionne hostrixd arrêté, c'est-à-dire quand on en a le plus besoin, et
il ne change rien : aucun dossier, aucune clé, aucune base n'est créé. Tant
que hostrixd tourne, sa base lui est laissée (elle n'est pas ouverte une
seconde fois) : les certificats et les nœuds se lisent alors dans
`GET /v1/status`. Le rapport ne contient **aucun secret** : il dit où sont
les choses et comment elles vont, jamais ce qu'elles contiennent, et chaque
clé, mot de passe, phrase secrète et adresse de canal de la configuration en
est rayé (`***`), même quand une erreur en répète un. On peut le coller dans
une demande d'aide.

| Symptôme | Où regarder |
| --- | --- |
| hostrixd ne démarre pas | `hostrixd --doctor` ; `journalctl -u hostrixd -e` ; `hostrixd --check-config` |
| « the database is damaged » | `hostrixd --restore-snapshot`, comme il le dit ; voir [Données endommagées](#données-endommagées) |
| « AUDIT LOG BROKEN » au démarrage | Des entrées ont été modifiées ou supprimées : restaurez une sauvegarde, cherchez qui avait accès |
| Un déploiement échoue | Ses étapes et journaux dans le tableau de bord ; la construction dans `hostrix.toml` |
| Un domaine n'a pas de certificat | Résout-il vers le serveur ? Le port 80 est-il joignable ? `proxy.acme_email` est-il donné ? |
| « not enough memory », « the disk is nearly full », « no port free » | Le déploiement a été refusé avant la construction : libérez ce qu'il dit, ou baissez `run.memory_mib` / `run.instances` |
| `507 storage_full` | Le disque est plein : faites de la place ; hostrixd écrit de nouveau aussitôt |
| `503` « the database is busy » | Beaucoup de changements à la fois : réessayez |
| Bloqué par le pare-feu | Depuis la console de l'hébergeur : `nft delete table inet hostrix`, puis corrigez `[firewall]` |
| Une adresse bannie par erreur | `hostrix-agent --unban <adresse>` |
