# La ligne de commande

`hostrix`, c'est HOSTRIX depuis un terminal ou un script. Il parle à
l'[API](api.md) comme n'importe quel autre client, avec les permissions du
compte connecté.

[English](../en/cli.md) · [Español](../es/cli.md)

```sh
hostrix login https://hostrix.example.com   # demande l'adresse e-mail et le mot de passe
hostrix apps
hostrix create shop --repository you/shop --branch main
hostrix create blog --image ghost:5           # une image déjà construite, sans dépôt; `hostrix image blog ghost:6`
hostrix send shop --create                  # ce dossier, sans dépôt; `hostrix send shop site.zip`
hostrix deploy shop --wait                  # sort avec 1 si le déploiement échoue
hostrix logs shop -f --grep error
hostrix rollback shop
hostrix call shop /report                   # demandé, sans attendre
hostrix run shop python manage.py migrate   # une fois, et dit ce qu'elle a écrit
hostrix hook shop                           # une adresse qu'un autre service appelle pour le déployer
hostrix lock shop                           # entre qui a son mot de passe ; `hostrix unlock shop`
hostrix close shop                          # ses visiteurs lisent un message ; `hostrix open shop`
hostrix status                              # sort avec 1 si quelque chose est critique
hostrix doctor
```

## L'obtenir

L'installateur met `hostrix` sur le serveur (`/usr/local/bin`), et les mises à
jour le gardent à la même version. Sur un autre Linux (x86_64 ou ARM64),
copiez-l'y depuis l'archive de release ; sur un autre système, construisez-le
depuis le dépôt : `cargo install --path apps/hostrix-cli`.

## Se connecter

`hostrix login <adresse>` demande l'adresse e-mail et le mot de passe (et le
code de l'application d'authentification, avec la double authentification),
crée un jeton d'API pour cet ordinateur, valable 90 jours (`--valid-days`),
et ne garde que ce jeton : le mot de passe n'est pas gardé, et ne passe
jamais par la ligne de commande. Dans un script, le mot de passe est lu dans
`HOSTRIX_PASSWORD`, ou un jeton créé à l'avance est lu sur l'entrée :
`hostrix login <adresse> --token-stdin`.

Se reconnecter à un serveur déjà connu remplace son jeton.
`hostrix logout` révoque ce jeton sur le serveur et oublie le serveur.

Les serveurs sont gardés dans `~/.config/hostrix/config.toml` (ou sous
`$XDG_CONFIG_HOME` ; `--config <fichier>` pour un autre), lisible par vous
seul. Une adresse en `http://` est refusée, puisque le jeton traverserait le
réseau en clair ; `--insecure` l'accepte, pour un réseau privé.

## Plusieurs serveurs

Chaque `login` est gardé sous un nom : l'hôte de l'adresse, ou `--name`.

| Commande | Ce qu'elle fait |
| --- | --- |
| `hostrix servers` | Les serveurs connus, le courant marqué `*` (jamais leurs jetons) |
| `hostrix use <nom>` | Les commandes suivantes vont à ce serveur |
| `hostrix --server <nom> …` | Cette commande va à ce serveur |

Sans fichier, comme en CI, `HOSTRIX_API_URL` et `HOSTRIX_API_TOKEN` désignent
le serveur ; `--server` l'emporte sur eux.

## Commandes

| Commande | Ce qu'elle fait |
| --- | --- |
| `whoami` | Le compte pour lequel le serveur vous prend |
| `apps`, `app <app>` | Les applications ; une seule avec ses environnements et ses domaines |
| `create <nom>`, `set <app>`, `delete <app> --confirm <nom>` | Crée, modifie, supprime une application |
| `deploy <app> [--env] [--commit] [--wait]` | Déploie ; `--wait` le suit jusqu'au bout |
| `deployments <app>`, `releases <app>` | Ce qui a été déployé, et les versions gardées |
| `rollback <app> [--version] [--force]` | Revient à la release précédente, ou à une version |
| `restart <app>`, `scale <app> [--instances] [--memory-mib] [--cpu-millis]` | Redémarre ; change la taille |
| `logs <app> [-f] [--grep] [--instance] [--limit]` | Les lignes écrites ; `-f` continue avec les nouvelles |
| `logs-to [<adresse>] [--app] [--header NOM=VALEUR] [--remove]` | Où les journaux sont [envoyés au fur et à mesure](apps.md#journaux-envoyés-ailleurs), hors du serveur : ceux d'une application, ou de toutes ; `--header NOM` demande la valeur |
| `env <app> [--env\|--project] [set\|unset\|import\|apply]` | Les [variables](apps.md#variables) d'une application : `set NOM=valeur` (`set NOM` la demande), `unset NOM`, `import <fichier>` ; `--apply` redéploie avec ; `--project` : celles que son projet donne à toutes ses applications |
| `domains <app> [add\|verify\|forward\|remove <domaine>]` | Les domaines d'une application |
| `triggers <app>`, `executions <app> [--state ÉTAT] [--source SOURCE] [--name NOM] [--limit N]`, `executions <app> show\|retry\|cancel ID` | [Ce qui appelle une application sans visiteur](apps.md#appels-sans-visiteur) : ses files, ses événements, ses horaires, ses enchaînements ; ce que chaque appel est devenu, en réessayer un, en arrêter un |
| `backups <app> [now\|policy\|off]` | Les sauvegardes propres à une application : sa politique et celles gardées ; une maintenant ; la fréquence, ce qui est gardé et où |
| `backups <app> check [<nom>]` | L'une d'elles (la dernière) restaurée à part, pour savoir qu'elle peut l'être |
| `backups <app> restorable`, `backups <app> restore <nom> --confirm <app>` | Les sauvegardes dont elle peut être restaurée ; ses volumes ramenés, ou un seul (`--volume`), ce qu'ils remplacent étant d'abord sauvegardé |
| `volumes <app> [take NOM [--to FICHIER]]` | Ses [volumes](apps.md#volumes) et ce qu'ils contiennent ; `take` écrit tout ce que l'un contient dans un seul fichier, `APP-NOM.tar.gz` ici sauf si vous dites où |
| `recovery [<app>] [--rpo <heures>] [--rto <minutes>]` | Ce qui serait perdu et le temps d'une restauration, mesurés face aux objectifs ; règle ceux d'une application (`--as-server` les oublie) |
| `tokens [create NOM [--role RÔLE] [--app APP] [--env ENV] [--org ORG] [--project PROJET] [--days N] \| revoke ID]` | Vos jetons d'API, [limités](operations.md#programmes-jetons-limités-règles-daccès) si vous le dites |
| `service-accounts [create \| show \| set \| delete \| add-key \| revoke-key \| trust \| distrust]` | Les [programmes](operations.md#programmes-jetons-limités-règles-daccès) qui agissent seuls, leurs clés, et ceux qui n'en ont pas besoin |
| `exchange <compte>` | Une clé d'une heure pour la CI qui prouve qui elle est |
| `access-rules [set NOM … \| enable NOM [--off] \| delete NOM]` | Ce qui est demandé en plus d'un rôle : d'où, à quelles heures, avec un second facteur |
| `keys [rotate secrets \| rotate identities \| rotate nodes [--leave] \| forget --yes]` | Les [clés du serveur](operations.md#les-clés-du-serveur) : ce que chacune protège, son âge, et leur remplacement |
| `audit [--action A] [--region [SERVER]] [--before N] [--limit N]`, `audit --collection` | Le [journal d'audit](operations.md#le-journal-daudit) : qui a fait quoi ; ceux [recueillis des régions](operations.md#un-seul-endroit-pour-tous-les-journaux) ; jusqu'où ils ont été recueillis et envoyés |
| `anomalies [--all] [--expected NUMBER]` | [Ce que les personnes et les programmes ne font jamais](operations.md#ce-qui-est-inhabituel), d'après le journal d'audit ; `--all` avec ce qui était prévu, `--expected` pour dire que l'une l'était |
| `security-incidents [NUMBER] [--all]` | Les [incidents de sécurité](operations.md#un-incident-de-sécurité) : l'un avec son numéro, `open TITRE [--account E-MAIL]`, `approve`, `refuse` ou `undo` une mesure, `close NUMÉRO CAUSE` ; `--all` avec ceux qui sont terminés |
| `consumption [--org ORG] [--month MOIS \| --from JOUR [--to JOUR]] [--days]` | [Ce qui a été consommé](billing.md#ce-qui-a-été-consommé), chose par chose ou, avec `--days`, jour par jour |
| `billing bill ORG [--month MOIS]`, `billing bills ORG [--months N]`, `billing budget ORG MONTANT\|none` | [Ce que paie une organisation](billing.md#ce-que-cela-coûte), où va le mois, et son budget |
| `billing settings`, `billing prices\|set-prices\|drop-prices`, `billing plans\|set-plan\|drop-plan` | Qui facture, [les prix](billing.md#ce-que-cela-coûte) et les formules |
| `billing show\|subscribe\|discount\|credit\|take-credit ORG …` | [Sa formule, sa remise, ses crédits](billing.md#formules-crédits-et-remises) |
| `billing close MOIS`, `billing invoices`, `billing invoice NUMÉRO [--org ORG] [--format FORMAT]`, `billing check` | [Les factures](billing.md#factures), et [si le compte est bon](billing.md#si-le-compte-est-bon) |
| `recommendations [NUMÉRO] [--all]`, `recommendations approve NUMÉRO --as CONDITIONS`, `recommendations refuse NUMÉRO [--note TEXTE]` | [Ce qui pourrait aller mieux](advice.md), et la réponse donnée |
| `forecast APP [--env ENV]` | [Où vont sa mémoire et son processeur](advice.md#où-vont-les-besoins) |
| `estimate APP [--env ENV] [--instances N] [--memory-mib N] [--cpu-millis N]` | [Ce que cela coûterait](advice.md#le-coût-avant-de-déployer), et s'il y a la place ; sort avec 1 s'il n'y en a pas |
| `simulate [--lose NŒUD\|region:RÉGION] [--add NOMBRExMIO/MILLIÈMES [--label NOM=VALEUR]] [--place NOMBRExMIO/MILLIÈMES [--region RÉGION]]` | [Ce que changerait un nœud perdu ou ajouté](advice.md#si-un-nœud-tombait) ; sort avec 1 quand quelque chose n'aurait pas de place |
| `compliance [--look]` | Ce que [l'installation exige d'elle-même](operations.md#ce-que-linstallation-exige-delle-même), et qui ne le respecte pas ; sort avec 1 quand une règle n'est pas respectée |
| `vulnerabilities [APP \| look APP \| accept APP NAME --reason WHY [--days N] \| refuse APP NAME]` | Les [vulnérabilités](operations.md#ce-qui-tourne--bibliothèques-vulnérabilités-provenance) connues de ce que font tourner les applications ; `accept` vit avec une pour un temps |
| `sbom APP [--build BUILD]` | De quoi est fait le build en production, ou un autre (CycloneDX) |
| `provenance APP [--build BUILD]`, `provenance --key` | Ce qui l'a fait, signé (SLSA) ; `--key` : la clé publique qui le vérifie |
| `edge <app>`, `purge <app> [--path] [--prefix] [--tag]` | [Ce qui répond devant une application](apps.md#devant-lapplication) ; vide son cache, partout |
| `edges` | Les nœuds qui répondent aux visiteurs proches d'eux |
| `status`, `incidents [--app] [--open]`, `nodes`, `regions [--drain R] [--reintegrate R]` | L'état du serveur, ce qui s'est mal passé, le cluster, ses régions et leurs machines |
| `incident NUMÉRO [take\|release\|note TEXTE]`, `approvals` | Un incident en entier : qui s'en occupe, ce qui en a été dit et fait ; ce qui attend votre réponse |
| `clusters [NOM] [--register RÉGION --save FICHIER] [--deploy APP] [--restart APP] [--scale APP --instances N] [--cancel ORDRE] [--remove]`, `clusters --uplink` | Les serveurs des autres régions, ce qu'ils font tourner et ce qu'on leur demande ; la liaison de ce serveur avec un serveur global |
| `machines [--org ORG] [images \| hosts \| create NOM --image IMAGE --key FICHIER [--host HÔTE] \| start \| stop \| restart \| retry \| resize \| usage \| console \| snapshot \| snapshots \| restore \| forget \| remove NOM]` | Les machines virtuelles : leur état et comment les ouvrir ; en crée une, la démarre, l'arrête, change sa taille, montre sa console, garde son disque tel quel et le remet, la supprime |
| `disks [--org ORG] [create NOM --size MIO [--machine M] \| attach NOM MACHINE \| detach \| grow \| retry \| snapshot \| snapshots \| restore \| forget \| remove NOM]` | Les disques à part des machines virtuelles : en crée un, le donne à une machine, le reprend, l'agrandit, le garde tel quel et le remet, le supprime |
| `networks [--org ORG] [create NOM ADRESSES \| show \| join NOM MACHINE [--subnet S] [--address A] [--group G] \| leave \| subnet NOM SOUS-RÉSEAU [ADRESSES] \| group NOM GROUPE [--remove] \| allow NOM GROUPE QUOI [--with QUI] [--out] \| revoke \| route NOM VERS [MACHINE] \| open NOM ENTRÉE ADRESSE:PORT PORT --to QUI [--udp] [--from ADRESSES] \| close \| name NOM APPELÉ [QUI] \| device NOM APPAREIL [--key CLÉ] [--route ADRESSES] [--group G] [--file FICHIER] \| link NOM [AUTRE LIEN] \| unlink NOM AUTRE \| check NOM DE À QUOI \| remove NOM]` | Les [réseaux privés](servers.md#des-réseaux-privés) des machines virtuelles : en crée un, y met une machine, dit qui peut parler à qui, et ce qui le refuse, ouvre des entrées depuis le dehors, donne des noms, laisse entrer téléphones, ordinateurs et autres réseaux par WireGuard |
| `services [--org ORG] [catalog [--refresh] \| read SERVICE \| install SERVICE [NOM] [--project PROJET] [--version VERSION] [--set NOM=VALEUR] [--accept EMPREINTE] \| install-all QUOI NOM \| show NOM \| update NOM [--version VERSION] [--accept EMPREINTE] \| rollback NOM [--data --confirm NOM] \| retry NOM \| remove NOM [--keep-data] --confirm NOM]` | Les [services](services.md) installés en un clic : ce qu'il y a, ce que l'un ferait, l'installe avec sa base, lui donne une version suivante, revient en arrière, retire tout |
| `service check DOSSIER`, `service publish DOSSIER --to DOSSIER` | Pour [en publier un](services.md#en-publier-un), signé |
| `databases [--org ORG] [engines \| create NOM MOTEUR[:VERSION] [--memory MIO] [--disk MIO] [--app APP] \| show \| give NOM APP [--secret NOM] [--environment ENV] \| take-back NOM APP \| address \| new-password \| resize \| start \| stop \| restart \| retry \| export NOM [--to FICHIER] \| import NOM \| copy NOM COPIE \| backups \| backup \| restore NOM [--at DATE] --confirm NOM \| update NOM [VERSION] \| standbys NOM NOMBRE \| switch NOM [SERVEUR] \| remove NOM]` | Les [bases de données](storage.md#bases-de-données) : PostgreSQL, MariaDB, MySQL, Valkey et Redis ; en crée une, la donne à une application, montre ce qu'elle prend et son adresse, change son mot de passe, la remet comme à n'importe quelle seconde, lui donne une version plus récente, garde une copie qui la suit sur un autre serveur et lui fait prendre sa place, la supprime |
| `copies [--org ORG] [show NOM \| now NOM \| restore NOM [--at DATE] [--into DISQUE] --confirm NOM]` | Les disques, les buckets et les bases copiés ailleurs : de quand, et où ; en fait une copie maintenant, en remet une |
| `buckets [--org ORG] [create NOM \| change NOM \| remove NOM \| list BUCKET [PRÉFIXE] \| put FICHIER BUCKET [CLÉ] \| get BUCKET CLÉ [FICHIER] \| delete BUCKET CLÉ \| link BUCKET CLÉ \| keys \| add-key NOM [--bucket BUCKET] [--write] \| revoke-key ID]` | Les [buckets](storage.md#buckets) : ce qu'ils contiennent et font ; envoie un fichier, le récupère, donne une adresse qui le lit ; les clés des programmes qui parlent S3 |
| `quorum [--add SERVEUR --address ADRESSE --save FICHIER] [--lead SERVEUR] [--remove SERVEUR]` | Les serveurs avec lesquels ce HOSTRIX continue : qui dirige, qui suit ; en ajoute un, lui donne la direction, le retire |
| `updates` | La version de HOSTRIX qui tourne, et comment s'est passée sa dernière mise à jour : la sauvegarde, chaque nœud |
| `plugins` | Les plugins externes : ceux installés, ceux qui attendent sur le serveur, ce qui est intégré |
| `plugins install <nom> [--accept <empreinte>]` | Dit qui a signé un paquet et ce qu'il pourra faire ; avec son empreinte, l'approuve et l'installe |
| `plugins enable\|disable <nom>`, `plugins remove <nom> --confirm <nom>` | En laisse tourner un, l'arrête, le supprime |
| `plugins revoke <quoi> --reason <pourquoi> --confirm <quoi>` | Une clé, un plugin ou une version qui n'y tournera plus jamais |
| `plugins available`, `plugins bring <nom>` | Ce qu'ont les éditeurs que vous nommez ; en fait venir un sur le serveur, à approuver |
| `plugin key\|pack\|read\|try\|publish` | Pour écrire un plugin, sur votre ordinateur : voir [Plugins](operations.md#en-écrire-un) |
| `report [--days] [--format markdown\|csv]` | Le rapport de la période |
| `doctor` | Si cet ordinateur peut parler au serveur : le fichier des jetons, TLS, les versions des deux, le compte, la durée qui reste au jeton, l'état |
| `api <MÉTHODE> <chemin> [--data JSON] [-q nom=valeur]` | N'importe quelle route de l'[API](api.md) |
| `completions <shell>` | Le script d'autocomplétion : bash, zsh, fish, elvish, powershell |

`hostrix <commande> --help` liste chaque option. `hostrix doctor` regarde
depuis votre ordinateur ; ce qui ne va pas sur la machine du serveur s'examine
là-bas avec [`hostrixd --doctor`](operations.md#dépannage).

## Pour les scripts

`--json` écrit ce que l'API a répondu au lieu d'un tableau. La sortie ne
contient que ce qui a été demandé ; les messages vont sur la sortie d'erreur.
Avec `logs -f --json`, chaque ligne est un objet JSON.

| Code de retour | Ce qui s'est passé |
| --- | --- |
| 0 | Fait |
| 1 | Quelque chose ne va pas sur le serveur : un état critique, un déploiement échoué, un problème trouvé par `doctor` |
| 2 | La commande n'est pas comprise, ou son fichier est inutilisable |
| 3 | Pas connecté, ou pas autorisé |
| 4 | Introuvable |
| 5 | Refusé : invalide, un conflit |
| 6 | Le serveur n'a pas été joint, ou a échoué |

```sh
hostrix apps --json | jq -r '.[].name'
hostrix deploy shop --commit "$GITHUB_SHA" --wait || exit 1
```

## Autocomplétion

```sh
hostrix completions bash > ~/.local/share/bash-completion/completions/hostrix
hostrix completions zsh > ~/.zfunc/_hostrix
hostrix completions fish > ~/.config/fish/completions/hostrix.fish
```
