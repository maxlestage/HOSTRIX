# Installation

[Documentation](README.md) · [English](../en/install.md) · [Español](../es/install.md)

## Le serveur

- N'importe quel VPS, de n'importe quel hébergeur, ou une machine à vous :
  x86_64 ou ARM64, avec systemd et la bibliothèque C de GNU 2.28 ou plus.
  L'installateur est essayé par la CI sur Debian 12 et 13, Ubuntu 22.04, 24.04 et
  26.04, AlmaLinux 8, 9 et 10, Fedora, Amazon Linux 2023, openSUSE Leap et Arch
  Linux ; ceux qui en sont faits (Rocky Linux, RHEL, CentOS Stream, Linux Mint…)
  s'installent de la même façon. Pas Alpine, qui a une autre bibliothèque C :
  choisissez une autre image.
- 2 Go de mémoire au moins (4 Go pour construire en conteneurs), 20 Go de disque.
- Ports 22, 80 et 443 joignables ; un domaine dont les enregistrements pointent
  vers le serveur si les applications doivent avoir des certificats.

## L'installateur

En root :

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh | bash
```

Il vérifie le système, installe ce qui manque (`curl`, `tar`, `nftables`,
`bubblewrap`…) avec les paquets du système, ouvre le web dans son pare-feu
(firewalld, ufw) s'il en a un, crée l'utilisateur système `hostrix` (sans connexion), télécharge la
dernière version, vérifie qu'elle est signée par HOSTRIX (Ed25519) et entière, l'installe, écrit la
configuration s'il n'y en a pas, la vérifie, et démarre les services.

Réglages, donnés en variables avant `bash` :

| Variable | Effet |
| --- | --- |
| `HOSTRIX_EMAIL=vous@example.com` | Crée aussi le compte propriétaire ; le mot de passe est demandé (laissé vide : choisi dans un navigateur, avec le lien donné à la fin) |
| `HOSTRIX_DOMAIN=hostrix.example.com` | Publie le tableau de bord à ce nom, en HTTPS (avec `HOSTRIX_EMAIL`, donnée à Let's Encrypt ; une adresse déjà configurée est gardée) |
| `HOSTRIX_DOMAIN=ip` | Pareil sans nom de domaine : à l'adresse du serveur, `https://203.0.113.5` |
| `HOSTRIX_PASSWORD=…` | Le mot de passe, donné d'avance (12 caractères ou plus) |
| `HOSTRIX_NAME="Votre nom"` | Le nom du propriétaire (`Owner` par défaut) |
| `HOSTRIX_DOCKER=1` | Installe aussi Docker, pour les applications en conteneurs et les [bases de données](storage.md#bases-de-données), qu'une nouvelle configuration permet alors |
| `HOSTRIX_MACHINES=1` | Installe aussi QEMU et passt, pour les [machines virtuelles](servers.md#machines-virtuelles), et les active dans une nouvelle configuration |
| `HOSTRIX_FIREWALL=1` | Active le pare-feu dans une nouvelle configuration, avec les ports d'écoute du serveur SSH |
| `HOSTRIX_ARCHIVE=/chemin.tar.gz` | Installe cette archive (faite par `scripts/package.sh`) au lieu de télécharger |
| `HOSTRIX_URL=https://…` | Où se trouve la version : son archive, `SHA256SUMS`, `RELEASE` et `RELEASE.sig` |
| `HOSTRIX_KEY=…` | La clé publique qui la signe, pour une version à vous ; vide : la signature n'est pas vérifiée |
| `HOSTRIX_START=0` | Installe sans démarrer les services |
| `HOSTRIX_MOVE_IN=/dossier` | Ramène ici le serveur mis dans ce dossier par `hostrixd --move-out` ([déménager](#changer-de-vps)) |
| `HOSTRIX_MOVE_PASSPHRASE=…` | Sa phrase, quand personne ne peut la taper |

## Ce qui est installé

| Chemin | Quoi |
| --- | --- |
| `/usr/local/bin/hostrixd`, `/usr/local/bin/hostrix-agent` | Les programmes |
| `/usr/local/bin/hostrix` | [La ligne de commande](cli.md) |
| `/usr/share/hostrix/dashboard/` | Le tableau de bord |
| `/etc/hostrix/hostrix.toml` | La configuration (`root:hostrix`, `0640`), jamais écrasée |
| `/etc/hostrix/hostrix.env` | Facultatif, créé par vous : les secrets de la configuration ([comment](configuration.md)) |
| `/var/lib/hostrix/` | Les données de hostrixd (`hostrix`, `0750`) |
| `/var/lib/hostrix-agent/` | L'état de l'agent : bannissements, version précédente (`root`, `0700`) |
| `/etc/systemd/system/hostrixd.service` | hostrixd, en `hostrix`, sans aucun privilège |
| `/etc/systemd/system/hostrixd.socket` | Ports 80 et 443, ouverts par systemd et gardés ouverts pendant les redémarrages |
| `/etc/systemd/system/hostrix-agent.service` | L'agent, en root, avec la seule capacité réseau |

## Les services

```sh
systemctl status hostrixd hostrix-agent
journalctl -u hostrixd -f            # ce que fait hostrixd
systemctl reload hostrixd            # applique les limites du proxy, sans fermer de connexion
systemctl reload hostrix-agent       # applique de nouveau le pare-feu
```

## Le compte propriétaire

Si aucun mot de passe n'a été donné, l'installation se termine par un lien :
ouvrez-le dans un navigateur, depuis un téléphone aussi, pour créer le premier
compte. Il sert une fois, pendant un jour, et seulement tant que le serveur n'a
aucun compte ; qui le tient possède le serveur, gardez-le donc pour vous. Pour
en avoir un autre (le précédent ne sert plus) :

```sh
runuser -u hostrix -- hostrixd --config /etc/hostrix/hostrix.toml --setup-link
```

Le tableau de bord s'ouvre ensuite sur votre compte : activez-y un second
facteur, et gardez ses codes de secours. Ou bien, en ligne de commande :

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --config /etc/hostrix/hostrix.toml --create-owner vous@example.com --name "Votre nom"
systemctl start hostrixd
```

Le mot de passe est lu sur la première ligne de l'entrée (ou dans
`HOSTRIX_OWNER_PASSWORD`), jamais sur la ligne de commande.

## Le tableau de bord

**À un nom à lui**, pour un téléphone et pour les webhooks de GitHub : faites
pointer le DNS de ce nom vers le serveur, puis dites-le dans
`/etc/hostrix/hostrix.toml` (`HOSTRIX_DOMAIN` le fait à l'installation) :

```toml
[api]
public_url = "https://hostrix.example.com"
[proxy]
acme_email = "vous@example.com"
```

et `systemctl restart hostrixd`. HOSTRIX s'y publie lui-même, par son propre
proxy, avec un certificat qu'il renouvelle ; en HTTP, il ne fait qu'envoyer
vers HTTPS. Aucune application ne peut prendre ce nom. Tant que le DNS ne
pointe pas encore vers le serveur, HOSTRIX réessaie seul.

**Sans nom de domaine**, à l'adresse IPv4 publique du serveur, avec un vrai
certificat de Let's Encrypt (il vit six jours, HOSTRIX le renouvelle bien avant) :

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh |
  HOSTRIX_DOMAIN=ip HOSTRIX_EMAIL=vous@example.com bash
```

La même ligne le fait sur un serveur déjà installé qui n'a pas d'adresse. Un
nom se choisit plus tard depuis le téléphone, dans *Menu → Serveur → Son
adresse* : HOSTRIX vérifie qu'il mène à ce serveur, obtient son certificat, puis
redémarre avec lui, et reste aussi à l'adresse d'avant. Vos applications, elles,
ont toujours besoin de leurs noms.

**Sans rien dire**, hostrixd n'écoute que sur `127.0.0.1:7070`, hors d'atteinte de
l'extérieur. Depuis votre ordinateur :

```sh
ssh -L 7070:127.0.0.1:7070 root@votre-serveur
```

puis <http://localhost:7070>. Si un autre proxy le publie à la place de HOSTRIX,
qu'il transmette le nom à `127.0.0.1:7070`, et réglez `api.public_url` et
`api.trust_proxy = true`.

Ce qu'il montre et ce qu'il fait :

- **Des pages** : la vue d'ensemble, les applications (déploiements, journaux,
  supervision, domaines, variables, secrets), les nœuds d'un cluster (vider, réintégrer),
  les alertes (incidents, ce qui est parti vers chaque canal, un test), le
  serveur, les runtimes installés, NUAGE (la base embarquée, son chiffrement,
  sa sauvegarde), les utilisateurs.
- **Tout le cloud depuis un téléphone** : ce qui attend votre réponse (**À
  approuver** : réparations, recommandations, mesures de sécurité, chacune avec sa
  raison, son risque et son coût), déployer, redémarrer, revenir en arrière et
  redimensionner une application, ses réglages (ce qu'elle demande, son canary, ses
  aperçus, ses volumes), un incident pris en charge et ce qui en a été dit, les
  organisations (membres, invitations, projets, limites), le journal, les
  extensions et les mises à jour.
- **Plusieurs régions d'un seul regard** (**Régions**) : ce qui va bien, ce qui est
  en ligne, ce qui reste, ce qui va mal ; chaque serveur d'une région s'ouvre, avec
  ce qu'il fait tourner, ce qui s'y est passé et ce qui lui est demandé.
- **Votre compte** : le second facteur (un code à scanner), le mot de passe, où vous
  êtes connecté, les jetons de l'API.
- **Un seul champ de recherche** pour les applications, les nœuds et les pages.
- **Les favoris** (l'étoile) passent en tête de la liste ; **cochez plusieurs
  applications** pour les redémarrer ou les déployer (leur environnement
  `production`) d'un coup.
- **Français, anglais ou espagnol**, **sombre ou clair** : la langue est celle
  du navigateur tant que vous n'avez pas choisi. Les messages du serveur
  lui-même (vérifications, erreurs, incidents) restent en anglais. Ces choix
  et les favoris sont gardés par le navigateur, pas par le serveur.
- **Installé comme une application**, depuis le menu du navigateur (« Ajouter
  à l'écran d'accueil ») : il faut HTTPS, ou `localhost`. Il s'ouvre alors même
  sans réseau, pour dire que le serveur est injoignable.
- **Lire sans le réseau**, si vous le demandez (**Mon compte**) : l'état du serveur,
  des applications et des incidents est gardé sur cet appareil, une semaine au
  plus, et montré avec son âge. Aucun secret ni aucune valeur de variable n'est
  gardé. Rien n'est fait pendant ce temps, ni mis de côté pour plus tard ; le
  serveur est interrogé de nouveau dès qu'il répond. Se déconnecter l'efface. Qui
  tient l'appareil peut le lire : ne l'activez pas sur un appareil partagé.

### Dans une fenêtre à lui

`hostrix-app` est le même tableau de bord, sans navigateur. Il se construit pour l'instant depuis
les sources (`cargo build --release -p hostrix-app`) et n'a été essayé que sous Linux :

- il demande d'abord l'adresse du serveur, et vérifie qu'un HOSTRIX y répond ; sans HTTPS, il
  refuse, sauf vers cette machine ou le réseau privé ;
- l'adresse, la session et les préférences tiennent dans un fichier que vous seul lisez
  (`~/.config/hostrix-app/kept.json`, ou le dossier `HOSTRIX_APP_DIR`) ; se déconnecter efface la
  session, *Un autre serveur* efface tout ce qui vient du premier ;
- les fichiers donnés (codes de secours, factures…) vont dans *Downloads* (ou *Téléchargements*),
  sans remplacer un autre ;
- se connecter avec Google ou un autre fournisseur, et relier GitHub, se font dans le navigateur ;
  les notifications restent celles du tableau de bord installé.

## Relier GitHub

Depuis un téléphone, une fois HOSTRIX publié à son nom : page **GitHub** du
tableau de bord, **Relier GitHub**. GitHub demande de nommer une App et
d'accepter, puis vous ramène ; **Choisir les dépôts** dit ceux que HOSTRIX peut
lire. Il n'y a rien à copier ni à redémarrer.

La même page déploie : touchez **Déployer** à côté d'un dépôt, gardez ou changez
le nom et la branche, et suivez le premier déploiement. Chaque push sur cette
branche déploie ensuite.

- L'App appartient à votre compte, ou à l'organisation que vous nommez, et ne
  s'installe que là. Elle lit le code, et peut écrire l'état des déploiements et
  sur les pull requests.
- Sa clé reste sur le serveur (`secrets/github-app.json`), pour `hostrixd` seul ;
  elle va dans les sauvegardes scellées et suit un déménagement. Quand l'adresse
  de HOSTRIX change, GitHub envoie les pushes à la nouvelle, tout seul. Restauré
  sur un autre serveur, HOSTRIX ne les prend pas de lui-même (ce peut être une
  copie) : une alerte le dit, et **Les envoyer ici**, sur la page **GitHub**, le
  fait.
- **Oublier cette App** efface sa clé ici ; supprimez-la aussi sur GitHub, dans
  *Settings → Developer settings → GitHub Apps*.
- Il faut un administrateur (`manage_settings`) pour relier ou oublier ;
  `[github]` dans `hostrix.toml` donne une App à la place.

### Vos fichiers, sans dépôt

Sur la page **GitHub**, sous **Les fichiers de cet appareil** : choisissez un `.zip` ou un
`.tar.gz` du projet, ou une page seule (`.html`), depuis un téléphone ou un ordinateur.
Dans un terminal, `hostrix send shop --create` emballe le dossier où il se trouve et
l'envoie : ce que git y ignore reste.

- Le projet est construit comme celui d'un dépôt. D'autres les remplacent, dans les
  **Réglages** de l'application ou avec `hostrix send shop` ; un retour en arrière remet en
  ligne ceux d'avant (les cinq derniers sont gardés, et ceux qui servent).
- `.git`, `node_modules` et les fichiers de secrets (`.env`) sont laissés de côté, et
  c'est dit : un secret va dans les [secrets](operations.md).
- 100 Mio au plus, 500 Mio une fois déballés. Ils vont dans les sauvegardes de HOSTRIX.
- Si un dépôt lui est donné plus tard, l'application le suit à la place.

### Une image déjà construite

`ghost:5`, `ghcr.io/vous/shop:1`…, sans dépôt : sur la page **GitHub**, sous **Une
image déjà construite**, donnez son nom (ou `hostrix create blog --image ghost:5`).

- Le port et les dossiers qu'elle garde sont ceux que l'image dit ; les deux peuvent
  être donnés en plus. Les dossiers sont des volumes, comme ceux de toute application.
- Chaque déploiement prend ce que l'image est alors dans son registre, par son
  empreinte : un retour en arrière démarre l'image même qui tournait avant. Un service
  qui en publie une peut appeler l'[adresse qui déploie](operations.md) l'application.
- **Mettre en ligne quand une nouvelle est publiée** (ou `hostrix set blog --auto-deploy
  true`) : ce que l'image est devenue est cherché chaque heure ; une image qui ne répond pas
  n'est pas mise en ligne, et un retour en arrière reste.
- Une autre version (`ghost:6`) : dans ses **Réglages**, ou `hostrix image blog
  ghost:6`, puis déployez.

### Images privées

Un Dockerfile qui part d'une image que tout le monde ne lit pas (`FROM
ghcr.io/acme/base:1`), dans un conteneur : sur la page **GitHub**, sous **Images
privées**, donnez le nom de l'image, et un compte de son registre avec un jeton qui
ne fait que lire les images (Docker Hub aussi : `docker.io`, qui permet alors plus de
téléchargements).

- Essayé d'abord sur cette image, il est gardé dans `secrets/registry-logins.json`,
  pour `hostrixd` seul, et va dans les sauvegardes scellées. Il y en a un par
  registre, donné par un administrateur (`PUT /v1/registries`) ; **Oublier son
  jeton** l'efface.
- Il sert aux applications dont le dépôt a été donné par qui gère l'installation. Le
  moteur seul le voit : aucune commande d'une construction, ni l'image.

### Un dépôt d'ailleurs

Sans App GitHub, ou ailleurs que sur GitHub (GitLab, Codeberg, Bitbucket, votre
propre serveur) : sur la page **GitHub**, collez l'adresse du dépôt sous
**N'importe quel dépôt public**, puis **Le déployer**.

- Personne n'annonce les pushes de ces dépôts : HOSTRIX regarde leurs branches
  toutes les deux minutes (`deployments.look_every_secs`) et déploie ce qui est
  nouveau. Il rattrape de même un push GitHub manqué pendant un arrêt. Revenir à
  une version précédente tient : seul un nouveau commit déploie.
- **Privé**, ailleurs que sur GitHub : la page demande un jeton de ce serveur, qui
  lit seulement les dépôts. Essayé d'abord, il est gardé dans
  `secrets/repository-tokens.json`, pour `hostrixd` seul, et va dans les
  sauvegardes scellées. Il en faut un par serveur, donné par un administrateur ;
  **Oublier son jeton** l'efface. Sur GitHub, l'App lit les dépôts privés.
- L'adresse est en `https://`, et son serveur est joignable depuis Internet : une
  adresse du réseau privé est refusée.
- Les aperçus des demandes de fusion et l'état des déploiements restent propres à
  GitHub.

## Mises à niveau

- Relancer l'installateur met à niveau les programmes, le tableau de bord et les
  unités ; la configuration et les données restent.
- Ou `hostrix-agent --update` : voir [Exploitation](operations.md#mises-à-jour).

### Depuis la 0.1.0

Les applications, les utilisateurs, les secrets et `hostrix.toml` restent comme
ils sont : aucun réglage n'a été retiré. Une seule fois, à la main :

1. **Sauvegardez, et gardez cette sauvegarde** : `hostrixd --backup-now`, hostrixd
   arrêté. La base
   gagne des tables que la 0.1.0 ne connaît pas, et la 0.1.0 refuse alors de
   démarrer dessus : y revenir demande de restaurer cette sauvegarde.
2. Les mises à jour sont désormais signées : ajoutez la clé des versions dans
   `/etc/hostrix/hostrix.toml`, sous la ligne `[updates]` qui s'y trouve déjà.
   Pas avant l'étape 1 : la 0.1.0 ne connaît pas ce réglage.

   ```toml
   public_keys = ["fae65c8fca77dc253d7c2d83e65c216562b593b71a3a7abf481cf9ee580b0f04"]
   ```

3. Lancez l'installateur de la nouvelle version. Il remplace aussi les services,
   ce dont le bac à sable des builds a besoin.
4. `hostrixd --doctor` dit ce qui reste à faire.

D'une version suivante à l'autre, la précédente démarre toujours sur la base :
une mise à jour qui échoue revient en arrière toute seule.

## Changer de VPS

HOSTRIX n'appartient à aucun hébergeur : le serveur entier (applications,
variables, secrets, volumes, comptes, configuration, avec `hostrix.env` et la
clé de la GitHub App) déménage dans un seul dossier, scellé sous une phrase de
votre choix (12 caractères ou plus).

Sur l'ancien serveur :

```sh
systemctl stop hostrixd hostrix-machines
runuser -u hostrix -- /usr/local/bin/hostrixd --move-out /var/lib/hostrix/move   # attend la phrase : tapez-la, puis Entrée
scp -r /var/lib/hostrix/move root@NOUVEAU-SERVEUR:/root/hostrix-move
```

Sur le nouveau, quel que soit son Linux :

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh \
  | HOSTRIX_MOVE_IN=/root/hostrix-move bash
```

Faites ensuite pointer le DNS de vos domaines vers lui. Chaque application y est
reconstruite depuis son commit (son dépôt doit être joignable), et les
certificats sont émis de nouveau. Mettez les nouvelles adresses dans
`domains.server_addresses` s'il était réglé. Ajoutez `HOSTRIX_DOCKER=1` pour des
applications en conteneurs, et `HOSTRIX_MACHINES=1` pour les machines
virtuelles, qui viennent aussi. Les bases de `[databases]` s'arrêtent, puis
viennent avec tout ce à quoi elles peuvent revenir : il leur faut
`HOSTRIX_DOCKER=1`, et un disque où elles tiennent une fois de plus dans le
dossier. Si `[database] encryption_key` était réglé, le
nouveau serveur a d'abord besoin du même. Gardez l'ancien serveur jusqu'à ce que
le nouveau réponde : rien n'y est supprimé. Le dossier contient tout :
supprimez-le des deux côtés une fois fini.

## Désinstallation

```sh
systemctl disable --now hostrixd hostrixd.socket hostrix-agent
nft delete table inet hostrix
rm /etc/systemd/system/hostrixd.service /etc/systemd/system/hostrixd.socket /etc/systemd/system/hostrix-agent.service
rm /usr/local/bin/hostrixd /usr/local/bin/hostrix-agent /usr/local/bin/hostrix
rm -r /usr/share/hostrix /var/log/hostrix-apps
```

`/etc/hostrix`, `/var/lib/hostrix` et `/var/lib/hostrix-agent` contiennent la
configuration et les données : ne les supprimez qu'une fois en possession d'une
sauvegarde dont vous n'avez plus besoin.
