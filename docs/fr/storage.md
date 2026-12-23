# Stockage

Ce que gardent les applications, et où : leurs [volumes](apps.md) sont des dossiers du serveur,
sauvegardés avec lui ; les buckets, ci-dessous, rangent des fichiers par nom pour tout
programme qui parle S3.

## Buckets

Un bucket est une réserve de fichiers (des *objets*), chacun avec sa clé :
`photos/2026/chat.jpg`. Les programmes qui écrivent dans Amazon S3 y écrivent de la même façon,
à une autre adresse : rien ne quitte votre serveur.

Dans `/etc/hostrix/hostrix.toml` :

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

Les sauvegardes du serveur contiennent la base et les volumes des applications. Les buckets, les
disques des machines virtuelles et les disques à part, bien plus lourds, sont copiés à côté, vers les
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

- **Seul ce qui change part.** Un bucket est regardé toutes les 15 minutes, un disque toutes les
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

Les pages **Machines** et **Buckets** les montrent aussi, et remettent celle que vous choisissez.

- **Dans un bucket**, ce qui manque revient, ce qui est là reste. Un bucket supprimé ne revient pas :
  sa clé a été détruite avec lui.
- **Un disque est remplacé** : ce qu'il contient depuis est perdu, ses snapshots aussi. Sa copie est
  d'abord ramenée en entier et vérifiée ; si quelque chose manque, rien ne change. Une machine qui
  tourne est arrêtée pour cela, puis redémarrée. Un disque à part se détache d'abord, ou sa
  machine s'arrête.
- **`--into`** remet le contenu dans un autre disque à part, d'au moins la même taille : pour regarder
  avant de remplacer, ou reprendre ce qui était dans une machine supprimée.

**Le serveur est perdu ?** Sur le nouveau, restaurez la
[sauvegarde du serveur](operations.md#sauvegardes) : ses clés, et la liste de ce qu'il y avait.
Remettez la même section `[copies]`, démarrez, puis `hostrix copies` dit ce qui peut revenir, et
`hostrix copies restore` remet chaque machine, chaque disque et chaque bucket.
