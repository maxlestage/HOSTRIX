# Stockage

Ce que gardent les applications, et où : leurs [volumes](apps.md) sont des dossiers du serveur,
sauvegardés avec lui ; les bases de données, ci-dessous, tournent et sont surveillées pour
elles ; les buckets rangent des fichiers par nom pour tout programme qui parle S3.

## Bases de données

PostgreSQL, MariaDB, MySQL, Valkey et Redis, tels que leurs éditeurs les font, sur votre
serveur. HOSTRIX les crée, les donne à vos applications, les redémarre et les surveille.

L'installateur les permet dans une nouvelle configuration quand
[Docker](install.md) est là. Sinon, la page **Bases de données** le propose à un
administrateur : *Faire tourner des bases ici*, avec la mémoire et le disque qu'elles ont toutes
ensemble. HOSTRIX redémarre avec, quelques secondes ; s'il ne démarre pas avec ce choix, il le
retire au démarrage suivant. Elles se coupent au même endroit, une fois la dernière supprimée.
Ce choix passe avant le fichier. Ou bien, dans `/etc/hostrix/hostrix.toml` :

```toml
[databases]
enabled = true
memory_mib = 2048   # ce qu'elles ont, toutes ensemble
```

puis `systemctl restart hostrixd`.

Le plus simple : dans les réglages d'une application qui en demande une, *Créer sa base
PostgreSQL* (ou MariaDB, ou Valkey) la crée, la lui donne et dit quand elle est prête ; il ne
reste qu'à déployer. Une base est d'une organisation : une application qui n'est d'aucune est
rangée dans celle que vous choisissez, ou dans `home`, créée pour elle, s'il n'y en a pas.
`POST /v1/apps/:id/needs/database` fait de même. Ensuite, depuis la page **Bases de données** ou un terminal :

```bash
hostrix databases create shop-db postgresql --app shop   # créée, et donnée à l'application shop
hostrix deploy shop                                      # qui lit DATABASE_URL dès maintenant
hostrix databases                                        # comment va chacune, et qui l'a
hostrix databases engines                                # ce qu'il y a, et dans quelles versions
hostrix databases create cache valkey:8.1 --memory 256
hostrix databases show shop-db                           # ce qu'elle prend
```

### Donnée à une application

- **Son adresse est un secret de l'application** : `DATABASE_URL` pour PostgreSQL, MariaDB et
  MySQL, `REDIS_URL` pour Valkey et Redis, ou le nom que vous dites (`--secret`). Personne n'a
  de mot de passe à recopier, et il est masqué dans les logs. L'application la lit dès son
  prochain déploiement ; ses constructions ne l'ont pas.
- **Un secret que vous avez écrit n'est jamais remplacé** : si l'application en a déjà un de ce
  nom, la base n'est pas donnée, et c'est dit.
- **Un autre mot de passe** (`hostrix databases new-password shop-db`) : le précédent n'ouvre plus
  rien, le secret est changé, et les applications en production redémarrent avec lui. Les
  autres environnements l'ont dès leur prochain déploiement.
- **Reprise** (`take-back`), son secret disparaît. Ce qui tourne encore connaît l'adresse :
  changez aussi le mot de passe.
- Pour une personne, `hostrix databases address shop-db` donne une adresse qui marche depuis le
  serveur ; depuis votre ordinateur, par `ssh -L`. C'est écrit dans le journal d'audit.

### Une copie, pour essayer

Un environnement autre que la production reçoit la base de la production, comme ses autres
secrets : ce qu'on essaie dans `staging` est alors fait aux vraies données. *Faire une copie* dans
le tableau de bord, ou :

```bash
hostrix databases copy shop-db shop-staging-db
hostrix databases give shop-staging-db shop --environment staging
```

- La copie contient ce que l'autre contient quand elle commence, sur le même serveur, avec la même
  version et la même taille ; l'autre continue pendant ce temps. Ce qui est écrit ensuite dans
  l'une n'est pas dans l'autre.
- **Donnée à un seul environnement**, elle est son `DATABASE_URL` à lui, dès son prochain
  déploiement ; la production garde la sienne. Une application a une même base une seule fois :
  dans tous ses environnements, ou dans un.
- Elle contient les vraies données, celles des personnes comprises : supprimez-la quand elle ne
  sert plus.
- PostgreSQL, MariaDB et MySQL. Ce que gardent Valkey et Redis, les applications l'écrivent à
  nouveau.

### Apportée d'ailleurs

Une base PostgreSQL, MariaDB ou MySQL hébergée ailleurs vient ici par son adresse, entière :
tables, vues, fonctions, compteurs. Dans le tableau de bord, *Bases de données*, puis **Apporter
des données d'ailleurs** ; ou :

```bash
hostrix databases create shop-db postgresql
hostrix databases import shop-db   # l'adresse est demandée : postgresql://utilisateur:motdepasse@hôte/nom
```

- **L'autre n'est que lue**, et celle-ci doit être vide : rien n'est jamais écrasé. Si la copie ne
  va pas au bout, celle-ci redevient vide, et il est dit pourquoi.
- **Ce qui s'écrit là-bas pendant ce temps ne suit pas** : fermez d'abord le site pour travaux
  (`hostrix close shop`), apportez les données, donnez la base à l'application, rouvrez.
- PostgreSQL lit une base de sa version ou d'une version antérieure ; MariaDB et MySQL lisent les
  deux. Une extension que ce PostgreSQL ne connaît pas est laissée, et il est dit laquelle.
- L'autre doit accepter ce serveur. Ajoutez `?sslmode=require` pour que tout soit chiffré en
  chemin ; son certificat n'est pas vérifié. Son adresse, avec son mot de passe, n'est dans aucun
  journal, et n'est écrite nulle part une fois que c'est fait.
- Ce que gardent Valkey et Redis n'est pas apporté : les applications l'écrivent à nouveau.

### Emportée

Ce que contient une base part avec vous, en entier, dans un seul fichier : *Emporter ses données*,
puis **Télécharger**, depuis un téléphone aussi ; ou :

```bash
hostrix databases export shop-db                # écrit shop-db.sql.gz ici
gzip -dc shop-db.sql.gz | psql "postgresql://…"   # n'importe où ailleurs
```

- Du SQL compressé pour PostgreSQL, MariaDB et MySQL, sans son nom ni son compte : tout serveur de
  son moteur le lit. Pour Valkey et Redis, un fichier RDB sur lequel ils démarrent.
- Elle continue pendant ce temps, et le fichier est ce qu'elle contenait au début.
- Le fichier reste un jour sur le serveur, qui doit avoir la place. L'adresse qui le donne vaut une
  heure : qui l'a lit tout. Chacune est écrite dans le journal d'audit.

### Comme elle était à n'importe quelle seconde

Chaque base est copiée en entier tous les jours, en marche, et tout ce qu'elle écrit est gardé
au fur et à mesure. Elle peut redevenir ce qu'elle était à n'importe quelle seconde des sept
derniers jours (`[databases] keep_days`) :

```bash
hostrix databases backups shop-db                                          # depuis quand
hostrix databases restore shop-db --at "2026-12-24 03:15" --confirm shop-db   # UTC
hostrix databases restore shop-db --confirm shop-db                        # comme gardée en dernier
hostrix databases backup shop-db                                           # une copie entière de plus
```

- **Elle est ce qu'elle était à la fin de cette seconde**, sur son serveur, pour les applications
  qui l'ont : même adresse, même mot de passe. Elle s'arrête pendant ce temps, de quelques
  secondes à la durée de relecture de ses données.
- **On peut aller et revenir** : ce qu'elle contenait avant de revenir en arrière est gardé aussi,
  aussi longtemps.
- **Essayer ne fait rien perdre** : si le retour échoue, la base reste comme elle était, et la
  raison est dite.
- **Sur le même serveur** : cela répare une erreur, pas un disque perdu. Pour cela, nommez une
  destination dans [`[copies]`](#copies-ailleurs) : les bases y vont avec tout ce à quoi elles
  peuvent revenir.
- Cela prend de la place en plus de la taille de la base : `hostrix databases backups` dit combien.
- Avec Valkey et Redis, la seconde est celle de la commande ; avec les autres, celle de la
  transaction.

### Une base de secours sur un autre serveur

Une copie d'une base la suit sur une autre machine, et prend sa place si elle est perdue. L'autre
machine est un [nœud d'un cluster](servers.md#un-cluster) qui donne de la place à des bases. Sur
elle, en root :

```sh
usermod -aG docker hostrix   # les bases tournent dans Docker
echo 'HOSTRIX_NODE_DATABASES=cpus=2,memory-mib=4096,disk-mib=20480' >> /etc/hostrix/node.env
systemctl restart hostrix-node
```

Ensuite, depuis la page **Bases de données** ou un terminal :

```bash
hostrix databases standbys shop-db 1   # une copie ; 2 au plus, 0 pour aucune
hostrix databases show shop-db         # Followed on node-1: 0 s behind
hostrix databases switch shop-db       # elle va là-bas ; rien n'est perdu
```

- **Perdue avec son serveur pendant 30 secondes**, la base continue depuis sa copie, à la même
  adresse, et vous êtes prévenu. Ce qui a été écrit dans les derniers instants peut manquer : la
  copie suit, la base ne l'attend pas.
- **Avec plus de 30 secondes de retard**, une copie ne prend pas le relais seule, car trop serait
  perdu : c'est `switch` qui décide.
- **À la demande**, la base n'écrit plus rien, sa copie reçoit tout, puis prend le relais :
  quelques secondes. Si elle ne le peut pas, la base continue où elle est, et dit pourquoi.
- **Celle d'avant la suit** dès que son serveur revient. Ce qu'elle avait est remplacé, sauf ce à
  quoi elle peut revenir.
- **Elles n'ouvrent aucun port** : les deux machines se parlent par la connexion du nœud, en TLS
  mutuel, et les applications passent par ce serveur. Si c'est lui qui est perdu, un autre doit
  [reprendre le Control Plane](servers.md#le-control-plane-sur-plusieurs-serveurs).
- Une copie suit aussi une erreur : c'est à cela que sert le retour à une seconde. Tant qu'une
  base est sur un nœud, c'est lui qui garde ce à quoi elle peut revenir : elle n'est ni dans
  `[copies]` ni dans `--move-out`. Faites-la d'abord revenir.

### À une seule organisation

Une base est à une organisation, compte dans ce qu'elle peut avoir, et n'est donnée qu'à ses
applications : celle qui quitte l'organisation la perd. Chacune tourne dans son propre
conteneur, sans aucun privilège et avec l'utilisateur de HOSTRIX, jamais root ; elle n'écoute
que sur la boucle locale du serveur et le pont de ses conteneurs, pas sur Internet, et
n'atteint pas les autres. Avec
`[network] between_apps = "restricted"`, le noyau la refuse aux applications qui ne l'ont pas
reçue, avant tout mot de passe.

### À savoir

- **Une version ne change que si vous le demandez.** `postgresql` prend la version conseillée,
  `postgresql:17` la plus récente connue de la série 17, `postgresql:17.12` celle-là même.
- **Une version plus récente** : `hostrix databases update shop-db` va à la dernière de sa série,
  `hostrix databases update shop-db 18` à une autre. Une copie entière est faite d'abord, puis la
  base s'arrête jusqu'à la fin : un instant dans une même série ; sinon le temps d'écrire de
  nouveau tout ce qu'elle contient, ce qui prend autant de disque en plus pendant ce temps. Si la
  nouvelle version ne démarre pas, la précédente revient avec ses données. On peut encore revenir
  à avant la mise à jour. Lisez ce que l'éditeur dit d'une nouvelle série : votre application
  devra peut-être changer.
- **Surveillées** : celle qui s'arrête est redémarrée, et c'est dit ; de même pour celle qui
  utilise 90 % de son disque ou de ses connexions. Le disque est surveillé, pas coupé : une
  base sans place pour écrire serait abîmée.
- **Ses données ne sont jamais refaites en silence** : une base dont les fichiers ont disparu
  échoue, et le dit.
- Une application sur [un autre nœud](servers.md) ne les atteint pas : seul ce serveur le fait.
- Les données sont dans `/var/lib/hostrix/databases`, un dossier pour chacune. HOSTRIX ne les
  chiffre pas : chiffrez le disque du serveur si vous en avez besoin.

## Buckets

Un bucket est une réserve de fichiers (des *objets*), chacun avec sa clé :
`photos/2026/chat.jpg`. Les programmes qui écrivent dans Amazon S3 y écrivent de la même façon,
à une autre adresse : rien ne quitte votre serveur.

Depuis la page **Buckets**, un administrateur choisit *Avoir des buckets ici*, comme pour les
[bases de données](#bases-de-données) : ils répondent alors sur ce serveur. Pour les publier aussi à un
nom à eux, dans `/etc/hostrix/hostrix.toml` :

```toml
[objects]
enabled = true
domain = "s3.example.com"   # son DNS mène à ce serveur ; sans lui, ce serveur seulement
```

puis `systemctl restart hostrixd`. Le proxy publie ce nom en HTTPS, avec son propre certificat.
Ensuite, depuis la page **Buckets** ou un terminal :

```bash
hostrix buckets create photos --limit 51200 --versions true   # 50 Gio au plus
hostrix buckets put chat.jpg photos 2026/                     # envoie un fichier
hostrix buckets list photos 2026/
hostrix buckets get photos 2026/chat.jpg
hostrix buckets link photos 2026/chat.jpg --seconds 600       # une adresse qui le lit, 10 minutes
hostrix buckets add-key site --bucket photos --write          # pour un programme
hostrix buckets                                               # ce que chacun contient et fait
```

### Depuis un programme

`add-key` donne ce que demande tout programme S3 : l'adresse (*endpoint*), la région
(`us-east-1`), l'identifiant de la clé et son secret, montré cette seule fois et gardé nulle
part. Une clé ne fait que lire sans `--write`, et n'atteint qu'un bucket avec `--bucket`.
Révoquée, elle n'ouvre plus rien, adresses signées avec elle comprises.

```bash
export AWS_ACCESS_KEY_ID=HXK… AWS_SECRET_ACCESS_KEY=…
aws configure set default.s3.addressing_style path
aws --endpoint-url https://s3.example.com --region us-east-1 s3 sync ./photos s3://photos/2026
```

Donnez-les à une application comme secrets : `hostrix secrets`.

À savoir :

- **Le bucket va dans le chemin** (`https://s3.example.com/photos/…`), jamais dans le nom du
  serveur : demandez au programme le *path-style*.
- **La signature est la version 4** (`s3v4`). boto3 signe encore ses *liens* à l'ancienne :
  donnez-lui `Config(signature_version="s3v4")`.
- **Ce qui est là** : lire, par morceaux et sous conditions ; écrire, copier, en plusieurs
  parties (*multipart*) aussi ; les listes, les versions, les suppressions groupées, les liens
  signés, CORS, les vérifications par CRC32, SHA-256 et MD5 (les autres sommes sont acceptées, pas
  vérifiées). 5 Gio au plus d'un coup, davantage en plusieurs parties.
- **Ce qui n'y est pas** répond `NotImplemented` au lieu de faire semblant : ACL, politiques,
  étiquettes, hébergement de site, notifications, conservation légale, chiffrement avec une clé
  du client.
- Essayé avec boto3, la ligne de commande d'AWS et s3cmd.

### Ce que fait un bucket

| Réglage | Effet |
| --- | --- |
| `--limit MIO` | Ce qu'il contient au plus, toutes versions comprises ; 10 Gio sans rien dire. Ce qui ne tient pas est refusé avant d'être écrit. Cela compte dans ce que l'organisation peut avoir |
| `--versions true` | Ce qui est remplacé ou supprimé est gardé, en version antérieure. `hostrix buckets list photos --versions` les montre |
| `--old JOURS` | Une version antérieure disparaît tant de jours après son remplacement |
| `--expire JOURS` | Un objet est supprimé tant de jours après son écriture |
| `--keep JOURS` | D'ici là, aucune version ne peut être supprimée, par personne, propriétaire compris. Ne peut qu'augmenter. Demande les versions |
| `--public true` | Tout le monde lit ses objets, sans clé, à condition d'en connaître l'adresse ; personne n'en a la liste |

Un bucket se supprime une fois vide. Les droits sont ceux de l'organisation : voir ses
applications permet de voir ses buckets, les gérer permet d'y écrire ; les clés demandent
`manage_secrets`.

### Comment ils sont gardés

- **Chiffrés** : les fichiers sont dans `data_dir/objects`, chaque bucket sous sa propre clé
  (XChaCha20-Poly1305), elle-même scellée par la clé maîtresse du serveur. Un disque volé sans
  `data_dir/secrets` ne livre rien. Changer la clé maîtresse ne réécrit pas les fichiers.
  Supprimer un bucket détruit sa clé : une copie de ses fichiers devient illisible.
- **Entiers ou pas du tout** : un objet apparaît une fois tout entier sur le disque. Une coupure
  de courant laisse celui qu'il y avait. Ce qui est envoyé et jamais terminé disparaît après
  sept jours.
- **Vérifiés** : chaque objet est relu tous les `check_days` (30). Un objet altéré n'est jamais
  rendu comme s'il était bon : la lecture s'arrête, une alerte est levée, et la page comme
  `hostrix buckets` disent lequel. Renvoyez-le, ou reprenez une version antérieure.
- **Sur un seul serveur, copiés ailleurs si vous dites où** : voir juste après. Comme ils ne sont que
  sur un serveur, `[objects]` et `[quorum]` sont refusés ensemble.

## Copies ailleurs

Les sauvegardes du serveur contiennent la base de HOSTRIX et les volumes des applications. Les
buckets, les [bases de données](#bases-de-données) des applications, les disques des machines virtuelles et les disques à part, bien plus lourds, sont copiés à côté, vers les
destinations de `[backups]` que vous nommez :

```toml
[[backups.destinations]]
name = "ailleurs"
s3.endpoint = "https://s3.example.com"
s3.bucket = "hostrix"

[copies]
to = ["ailleurs"]
```

Cette destination peut être un autre serveur HOSTRIX, avec ses propres
[buckets](#buckets) : chacun peut garder les copies de l'autre. Prenez-y une clé faite pour ce seul
bucket (`hostrix buckets add-key copies --bucket copies --write`).

- **Seul ce qui change part.** Un bucket ou une base est regardé toutes les 15 minutes, un disque toutes les
  24 heures. Le contenu est découpé en morceaux, et un morceau déjà là-bas n'est pas renvoyé.
- **Chiffrées** avec `data_dir/secrets/backup.key`, comme les sauvegardes : la destination ne lit ni
  le contenu ni les noms. Sans cette clé, elles sont illisibles.
- **Les disques sont pris en marche**, comme si l'on coupait le courant à cet instant. Pour une base
  de données dans une machine, gardez aussi son export.
- **Relues.** La plus récente de chaque destination est relue en entier toutes les
  `backups.check_every_hours`. Un morceau perdu ou altéré est renvoyé, et une alerte le dit.
- **Un objet altéré sur ce serveur est réparé tout seul** depuis sa copie.
- **Gardées** : les 3 dernières, puis la dernière de chacun des 7 jours et des 4 semaines. Celles de
  ce que vous avez supprimé restent 30 jours. Tout cela se règle dans
  [`[copies]`](configuration.md#copies).
- **Pas les machines d'un hébergeur** : leurs disques sont chez lui.

```sh
hostrix copies                              # tout ce qui est copié, et de quand
hostrix copies show data                    # chaque copie, et où elle est
hostrix copies now data                     # une copie maintenant
hostrix copies restore data --confirm data  # la plus récente, remise à sa place
hostrix copies restore data --at 2026-12-20T03:00:00Z --into essai --confirm essai
```

Les pages **Machines**, **Buckets** et **Bases de données** les montrent aussi, et remettent celle que vous choisissez.

- **Dans un bucket**, ce qui manque revient, ce qui est là reste. Un bucket supprimé ne revient pas :
  sa clé a été détruite avec lui.
- **Une base est remplacée**, telle qu'à sa dernière copie ; `hostrix databases restore` va ensuite à
  n'importe quelle seconde que sa copie contient. Celle qui a été supprimée revient avec `--into`
  dans une autre, créée avec le même nom et le même moteur.
- **Un disque est remplacé** : ce qu'il contient depuis est perdu, ses snapshots aussi. Sa copie est
  d'abord ramenée en entier et vérifiée ; si quelque chose manque, rien ne change. Une machine qui
  tourne est arrêtée pour cela, puis redémarrée. Un disque à part se détache d'abord, ou sa
  machine s'arrête.
- **`--into`** remet le contenu dans un autre disque à part, d'au moins la même taille : pour regarder
  avant de remplacer, ou reprendre ce qui était dans une machine supprimée.

**Le serveur est perdu ?** Sur le nouveau, restaurez la
[sauvegarde du serveur](operations.md#sauvegardes) : ses clés, et la liste de ce qu'il y avait.
Remettez la même section `[copies]`, démarrez, puis `hostrix copies` dit ce qui peut revenir, et
`hostrix copies restore` remet chaque machine, chaque disque, chaque bucket et chaque
base de données.
