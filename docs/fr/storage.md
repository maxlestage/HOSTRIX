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
- **Sur un seul serveur, une seule fois** : les fichiers ne sont encore dans aucune sauvegarde de
  HOSTRIX, ni copiés sur un autre serveur. Pour ce que vous ne pouvez pas perdre, gardez une
  copie ailleurs (`aws s3 sync`, `rclone`). Pour la même raison, `[objects]` et `[quorum]` sont
  refusés ensemble. Ils suivent bien le serveur vers
  [un autre VPS](install.md#changer-de-vps).
