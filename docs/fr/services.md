# Services

Ce que d'autres ont fait, installé en un clic sur votre serveur : un coffre à
mots de passe, une surveillance, un blog, avec la base qu'il leur faut. Chacun
est ensuite une application comme les autres : ses journaux, ses domaines, ses
[variables](apps.md#variables) et ses sauvegardes sont aux mêmes endroits. La
page **Services** du tableau de bord fait aussi tout cela, depuis un téléphone.

## En installer un

```sh
hostrix services catalog                         # ce qu'il y a
hostrix services read miniflux                   # ce que c'est, et ce qu'il ferait
hostrix services install miniflux feeds --set ADMIN_USERNAME=ada
hostrix services                                 # où il en est, et où il répond
```

- **Ce qu'il lui faut est créé** : ses réglages, ses secrets, ses volumes, et une
  [base de données](storage.md#bases-de-données) à lui quand il en veut une
  (`[databases]` doit alors être activé). Son adresse est sous `domains.base`, ou
  un [domaine](apps.md#domaines-et-certificats) que vous ajoutez.
- **Un mot de passe que HOSTRIX fabrique pour se connecter est dit une fois**, à
  l'installation : notez-le. Donné par vous avec `--set`, c'est le vôtre.
- Il appartient à un projet d'une organisation : `--org` et `--project` quand il
  y en a plusieurs. Il n'a pas de dépôt : il est déployé depuis ce qui a été lu à
  l'installation, gardé dans la base de HOSTRIX.

| Service | Pour quoi | Sa base |
| --- | --- | --- |
| `gitea` | Des dépôts Git | - |
| `grafana` | Dessiner des mesures | - |
| `meilisearch` | Un moteur de recherche | - |
| `memos` | Des notes courtes | - |
| `miniflux` | Lire des flux | PostgreSQL |
| `ntfy` | Des notifications sur un téléphone | - |
| `umami` | Compter les visites, sans cookies | PostgreSQL |
| `uptime-kuma` | Surveiller des sites | - |
| `vaultwarden` | Des mots de passe | - |
| `wordpress` | Un site ou un blog | MariaDB |

La première personne qui ouvre `gitea`, `memos`, `uptime-kuma`, `vaultwarden` ou
`wordpress` peut en créer le compte : ouvrez-le tout de suite.

### Plusieurs d'un coup

```sh
hostrix services install-all watch home          # home-… : Uptime Kuma, ntfy, Grafana
```

`watch`, `team` (Gitea, Memos, Vaultwarden), `site` (WordPress, Umami, Uptime
Kuma) et `web-app` (une application à remplacer par la vôtre, son PostgreSQL et
son cache : donnez-lui un dépôt quand vous en avez un). Toutes les parties sont
créées, ou aucune.

## Les versions suivantes

```sh
hostrix services update feeds                    # à la plus récente, ou --version
hostrix services rollback feeds                  # la version d'avant, les données telles quelles
hostrix services rollback feeds --data --confirm feeds   # et les données d'alors
```

- **Avant une mise à jour**, ses volumes sont copiés sur le serveur (il s'arrête
  pendant ce temps, et il faut la place) et ses bases doivent avoir une
  sauvegarde où revenir. Une seule copie est gardée : celle de la dernière mise à
  jour.
- **Une version qui ne démarre pas ne change rien** : la précédente continue, et
  `hostrix services` dit pourquoi.
- `--data` perd ce qui a été écrit depuis ; les volumes tels qu'ils sont sont mis
  de côté jusqu'au changement suivant.
- Rien n'est mis à jour tout seul. Ce que HOSTRIX propose suit ses propres
  versions ; ce que d'autres publient est regardé chaque heure, ou tout de suite
  avec `hostrix services catalog --refresh`.

## En retirer un

```sh
hostrix services show feeds                      # ce qui part avec lui
hostrix services remove feeds --confirm feeds    # tout
```

Son application, ses adresses, ses secrets, ses images, ses volumes et leurs
copies, ses bases et leurs sauvegardes. Une base dont une autre application se
sert reste. `--keep-data` laisse les volumes et les bases.

## Les services que d'autres publient

Seulement ceux des éditeurs que vous nommez, chacun pour les services que vous
nommez. Dans `hostrix.toml`, puis hostrixd redémarré :

```toml
[[plugins.publishers]]
name = "acme"
keys = ["<clé publique>"]
services = ["notes"]
url = "https://acme.example.org/hostrix"         # ou un dossier du serveur : /srv/acme
```

- **Signés** : un paquet qui n'est pas signé par une de ces clés, ou dont le nom
  n'est pas dans `services`, n'existe pas. Un éditeur ne peut pas prendre le nom
  d'un service livré avec HOSTRIX.
- **Lus, puis acceptés** : `hostrix services install notes` montre d'abord ses
  images, les commandes lancées pour le fabriquer, ce qu'il garde et ce qu'il
  reçoit, et n'installe rien. Redit avec `--accept` et l'empreinte montrée, il
  installe cela et rien d'autre ; une mise à jour aussi.
- **Vérifiés** : refusés, quel que soit le signataire, quand une image n'est pas
  figée par son empreinte, quand le Dockerfile lit le web (`ADD`), une autre
  image ou un secret de la construction, ou quand son `hostrix.toml` n'est pas
  celui d'un conteneur.
- **Enfermés**, comme tout [conteneur](apps.md#natif-ou-conteneur) : aucun
  privilège, pas root, ses volumes et rien d'autre du serveur. Il peut joindre
  Internet, et ce qu'on lui donne : c'est cela que l'on confie à son éditeur.

### En publier un

Un dossier avec `service.json`, `hostrix.toml`, un `Dockerfile` et rien
d'inutile. Ceux de HOSTRIX sont dans [`services`](../../services), pour partir de
là.

```sh
hostrix plugin key acme.key                       # une fois ; à garder secrète
hostrix service check notes                       # ce qui est refusé, et ce qu'il ferait
PLUGIN_KEY=$(cat acme.key) hostrix service publish notes --to public
```

`public` contient alors le paquet et `index.json` : servez ce dossier en HTTPS,
tel quel. Une version publiée ne change plus jamais : augmentez `version`. Les
plugins se publient de même, `hostrix plugin publish ntfy --to public` ; ceux qui
nomment `acme` les voient avec `hostrix plugins available`, en font venir un avec
`hostrix plugins bring ntfy`, puis [l'approuvent](operations.md#en-installer-un).

Dans `service.json`, chaque réglage a un de `default`, `fill = "url"` (sa propre
adresse) ou `generate` (un secret de tant de caractères), ou bien il est demandé.
`told` : ce qui est fabriqué est dit à qui installe.
