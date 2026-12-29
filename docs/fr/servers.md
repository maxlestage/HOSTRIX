# Plusieurs serveurs

Trois façons, pour trois besoins, et des machines sur un serveur :

| | Ce que cela donne |
| --- | --- |
| **Des serveurs côte à côte** | Chacun son HOSTRIX, ses applications, ses sauvegardes ; une ligne de commande et un téléphone pour tous |
| **Un cluster** | Un HOSTRIX qui fait aussi tourner des applications sur d'autres machines, les surveille et les met à jour |
| **[Le Control Plane sur plusieurs serveurs](#le-control-plane-sur-plusieurs-serveurs)** | Le même HOSTRIX sur trois machines : si l'une est perdue, une autre continue |
| **[Des machines virtuelles](#machines-virtuelles)** | Des systèmes à vous sur le serveur, ouverts par SSH, à côté des applications |

> **Ce qu'un cluster n'est pas.** Le proxy, la base et les builds restent sur la
> machine de `hostrixd` : perdre un nœud déplace ses instances, perdre cette
> machine arrête les sites, sauf si [d'autres sont prêtes à prendre le
> relais](#le-control-plane-sur-plusieurs-serveurs). Dans tous les cas, ayez des
> [sauvegardes envoyées ailleurs](operations.md#sauvegardes).

## Des serveurs côte à côte

Installez HOSTRIX sur chacun ([Installation](install.md)), puis :

```sh
hostrix login https://hostrix.example.com --name paris
hostrix login https://hostrix.example.net --name madrid
hostrix --server madrid status
```

Pour partager une application, déployez-la sur les deux et laissez votre DNS
choisir ; chacun a sa base et ses fichiers, que HOSTRIX ne copie pas de l'un à
l'autre.

## Un cluster

Depuis le tableau de bord, d'un téléphone aussi. HOSTRIX doit avoir une adresse en
`https://` ([un nom, ou celle du serveur](install.md)) :

1. Page **Nœuds** → *Avoir des nœuds*. HOSTRIX redémarre avec eux.
2. *Ajouter une machine* : son nom, et si elle garde aussi des
   [copies des bases](storage.md) (Docker y est alors installé, et la moitié de la machine leur
   est donnée).
3. Lancez la ligne donnée sur la nouvelle machine, en root : dans la console de son
   fournisseur, ou comme script de démarrage à sa création (`cloud-init`). La page dit
   quand elle est là.

La ligne marche une fois, pendant une heure, et vaut une clé : gardez-la pour vous. La
machine est neuve, avec le même type de processeur que le serveur. Rien ne s'ouvre, ni
sur elle ni sur le serveur : elle l'appelle sur le port 443, en TLS mutuel, et se
reconnecte toute seule. Avec `certificates = "local"`, la machine doit d'abord faire
confiance à l'autorité du serveur (`<data_dir>/ssl/local-authority.pem`).

Depuis un terminal :

```sh
hostrix api POST /v1/nodes/invitations --data '{"name":"node-1"}'   # la ligne
hostrix nodes
```

| Pour | Commande |
| --- | --- |
| Le mettre à l'écart, avant un arrêt | `hostrix api POST /v1/nodes/node-1/drain` |
| Le reprendre, aussi après une perte | `hostrix api POST /v1/nodes/node-1/reintegrate` |
| Dire ce qu'il est | `hostrix api PUT /v1/nodes/node-1/labels --data '{"labels":{"disk":"nvme"}}'` |
| Le retirer | `hostrix api DELETE /v1/nodes/node-1` |

Son nom peut ensuite servir à une autre machine, sauf s'il gardait le volume d'une
application.

Un nœud silencieux depuis 30 secondes est perdu : une alerte le dit. Les
[mises à jour](operations.md#mises-à-jour) prennent les nœuds un par un, avant le
serveur. Réglages : [`[cluster]`](configuration.md#cluster).

### Sans adresse en `https://`

Les nœuds se connectent alors à un port à eux. Sur le serveur, dans `hostrix.toml`, puis
redémarrez hostrixd et faites `systemctl reload hostrix-agent` :

```toml
[cluster]
listen = "0.0.0.0:7443"

[firewall]
open_tcp = [7443]
```

Le pare-feu que le serveur avait avant HOSTRIX doit aussi la laisser entrer :
`ufw allow 7443/tcp`, ou
`firewall-cmd --permanent --add-port 7443/tcp && firewall-cmd --reload`.

1. Enregistrez la machine. La réponse n'est donnée qu'**une fois** et contient
   ses clés :

   ```sh
   hostrix api POST /v1/nodes --data '{"name":"node-1"}' > node.json
   ```
2. Sur la machine, avec `hostrix-node` et son service tirés de l'archive de HOSTRIX, en
   root :

   ```sh
   useradd --system --home-dir /var/lib/hostrix-node --create-home hostrix
   install -m 0755 hostrix-node /usr/local/bin/
   install -m 0644 hostrix-node.service /etc/systemd/system/
   install -d -m 0750 -g hostrix /etc/hostrix
   install -m 0640 -g hostrix node.json /etc/hostrix/node.json
   cat > /etc/hostrix/node.env <<END
   HOSTRIX_NODE_ENROLLMENT=/etc/hostrix/node.json
   HOSTRIX_NODE_CONTROL=<le serveur>:7443
   END
   systemctl daemon-reload && systemctl enable --now hostrix-node
   ```

### Une application sur les nœuds

Dans ses *Réglages*, *Où elle tourne* → *Aussi sur les nœuds*, puis un déploiement. Ou
son `hostrix.toml` le demande ; sans cela, elle reste sur le serveur :

```toml
[run]
instances = 2

[placement]
nodes = true
labels = { disk = "nvme" }  # facultatif : seulement les nœuds ainsi étiquetés
```

Le build se fait sur le serveur ; ce qu'il produit est envoyé à chaque nœud,
comparé à son empreinte, une fois par version. Chaque instance va sur le nœud qui
en a le moins de l'application, puis qui a le plus de mémoire libre. Le site garde
son adresse : le proxy joint les instances par les connexions que les nœuds
ouvrent, en TLS mutuel. Leurs journaux, leur santé et leur consommation se lisent
comme ceux des autres.

| Quand | Ce qui se passe |
| --- | --- |
| Aucun nœud ne peut la prendre (aucun en ligne, pas de place, pas l'étiquette) | Elle tourne sur le serveur ; le journal de hostrixd dit pourquoi |
| Une instance plante | Elle est relancée, sur un nœud choisi à nouveau |
| Un nœud est perdu | Ses instances démarrent sur les autres, aux mêmes adresses ; revenu, il doit arrêter celles qu'il a gardées, et ne prend rien avant d'être réintégré |
| hostrixd redémarre | Les nœuds ont 15 secondes pour se connecter, puis les applications démarrent |
| Le nœud est à l'écart | Ce qu'il fait tourner y reste jusqu'au prochain déploiement |

### Choisir la région, le pays, et séparer les instances

```toml
[placement]
nodes = true
regions = ["paris", "lyon"]  # là et nulle part ailleurs, la préférée d'abord
countries = ["FR"]           # ses données restent dans ces pays
spread = "zone"              # node (défaut), zone ou region
```

- **`regions`** : les instances vont dans la première qui peut les prendre ; si
  aucune ne peut, le démarrage échoue en disant pourquoi. Elles ne reviennent sur
  le serveur que si sa région, `local`, est dans la liste.
- **`countries`** : les requêtes, les journaux, les secrets et les builds passent
  par le serveur, et une sauvegarde du serveur contient les données de toutes les
  applications. Le pays de la région `local` et celui de chaque destination de
  [`[backups]`](configuration.md#backups) doivent donc être dits et être dans la
  liste ; sinon le déploiement est refusé avant le build. Si un réglage change
  ensuite, une alerte critique le dit, mais rien n'est arrêté ni effacé.
- **`spread`** : les instances vont d'abord là où l'application en a le moins :
  la région, puis la zone, puis le nœud.

La page **Régions** du tableau de bord (ou `hostrix regions`) crée les régions et
les zones, dit où est chaque nœud, de quoi il est fait et ce qu'il a de libre. Une
région **vidée** ne prend plus d'instance, le temps d'une maintenance. Une région
dont aucun nœud ne répond est **injoignable** : une alerte le dit, et ses instances
démarrent dans une autre région permise.

### Des bordures

Un nœud peut répondre aux visiteurs proches de lui, sur les ports du web de sa
machine. Sur cette machine, déjà un nœud, en root :

```sh
install -m 0644 hostrix-edge.socket /etc/systemd/system/
cat >> /etc/hostrix/node.env <<END
HOSTRIX_NODE_EDGE_HTTP=[::]:80
HOSTRIX_NODE_EDGE_HTTPS=[::]:443
HOSTRIX_NODE_EDGE_CACHE_MIB=512
END
systemctl daemon-reload && systemctl stop hostrix-node
systemctl enable --now hostrix-edge.socket && systemctl start hostrix-node
```

Elle répond pour les applications qui ont [`[edge] nodes = true`](apps.md#devant-lapplication),
dans les régions et les pays qu'elles acceptent (ceux de `[placement]` quand
`[edge]` n'en dit aucun). Pour chaque requête, elle prend ce que son cache a ;
sinon une instance qu'elle fait tourner elle-même ; sinon elle interroge le serveur,
par le TLS mutuel qu'elle ouvre.

- **Ses réglages viennent à elle** : les domaines, leurs limites, leurs certificats
  et chaque renouvellement, en quelques secondes. Elle les garde sur son disque,
  lisibles par son compte seulement.
- **Une purge**, donc chaque déploiement, atteint chaque bordure avant que la
  commande réponde. Une bordure absente prend celles qu'elle a manquées à son
  retour ; d'ici là, elle continue de donner ce qu'elle a gardé.
- **Sans le serveur**, elle continue avec ce qu'elle sait : son cache, les
  instances qu'elle fait tourner.
- `hostrix edges`, et la page Régions : si chacune est à jour, ce qu'elle a répondu
  dans la dernière heure, à quelle vitesse, et la part venue de son cache. `hostrix
  edge <app>` le dit par région, pour une application.

Une bordure a les clés privées des certificats des domaines pour lesquels elle
répond : n'en faites une que d'une machine aussi sûre que le serveur lui-même.

**La bordure qu'un visiteur atteint dépend du DNS**, pas de HOSTRIX : donnez au
domaine l'adresse du serveur et de ses bordures, par pays ou par région chez un
fournisseur de DNS qui sait le faire, ou à tour de rôle sinon. Les certificats sont
toujours demandés par le serveur : Let's Encrypt peut interroger une bordure, qui
transmet.

### Un serveur complet par région

Un nœud ne décide de rien : loin de son serveur, il garde ce qui tourne, sans plus.
Une région qui doit vivre seule a son propre HOSTRIX, avec sa base, son proxy et
ses nœuds. Un serveur **global** la suit et lui donne des ordres.

1. Sur le serveur global, `[cluster] listen` est réglé, comme pour les nœuds, et la
   région existe. Enregistrez-y l'autre serveur :

   ```bash
   hostrix clusters paris --register france --save region.json
   ```

   Le fichier contient une clé privée et n'est donné qu'**une fois**.
2. Mettez-le sur le serveur de la région (`install -m 0640 -g hostrix region.json
   /etc/hostrix/region.json`), effacez les autres copies, puis dans son `hostrix.toml` :

   ```toml
   [region]
   enrollment = "/etc/hostrix/region.json"
   control = "cloud.example.com:7443"
   ```

   Redémarrez-y hostrixd. Il se connecte de lui-même : aucun port à ouvrir chez lui.
3. `hostrix clusters paris` dit ce qu'il fait tourner et ce qui s'y est passé ; la
   page **Régions** le montre aussi.

```bash
hostrix clusters paris --deploy shop --commit 1a2b3c4   # ou --restart shop
hostrix clusters paris --scale shop --instances 3
hostrix clusters --uplink                               # vu de la région
```

**Coupé du serveur global**, le serveur de la région continue : ses applications
servent, et on y déploie comme avant. Au retour, il dit ce qu'il fait tourner, puis
ce qui s'est passé (10 000 événements gardés au plus), puis reçoit les ordres qui
l'attendaient.

**Un ordre est fait une fois au plus.** Il est refusé (`conflict`) si un autre
commit sert depuis qu'il a été donné, et n'est plus fait passé 24 heures
(`valid_minutes` dans l'API). Avec `orders = false`, la région est vue et n'obéit pas.

`hostrix clusters paris --remove` coupe et refuse ce serveur ; ce qu'il fait tourner
continue.

**Ce qui reste sur le serveur** : les applications en conteneur (et donc leurs
volumes), dont l'image n'est que là.

**Ce sur quoi une application ne doit pas compter**, sur un nœud : `localhost`. Une
base ou une autre application du serveur n'y est pas ; les adresses internes des
applications (`HOSTRIX_SERVICE_…`) sont celles du serveur. Donnez-lui une adresse que le
nœud peut joindre. HOSTRIX installe seul Node.js, Python, Go, Rust, Java, Maven, Gradle, .NET,
Bun, Deno, Rythme et Facile sur un nœud ; Ruby et PHP doivent y être installés, comme sur le
serveur. Ses instances tournent sous l'utilisateur du nœud, sans service systemd
pour chacune.

## Le Control Plane sur plusieurs serveurs

Pour que perdre la machine de `hostrixd` n'arrête ni l'administration ni les
applications des nœuds : trois serveurs (ou cinq) ont le même état, **un seul dirige**,
les autres attendent. S'il est perdu, un autre dirige en une dizaine de secondes.

| Serveurs | Pertes supportées |
| --- | --- |
| 1 ou 2 | Aucune : à deux, celui qui reste ne sait pas distinguer une perte d'une coupure, et attend |
| 3 | 1 |
| 5 | 2 |

1. Donnez aux trois le **même `hostrix.toml`** et le même `hostrix.env`, et ouvrez le
   port 7444 entre eux. Sur le premier, qui peut déjà avoir ses données, ajoutez puis
   redémarrez hostrixd :

   ```toml
   [quorum]
   listen = "0.0.0.0:7444"
   name = "cloud-1"
   address = "cloud-1.example.com:7444"
   ```

2. Demandez-lui le ticket de chacun des autres. Il contient une clé privée et n'est donné
   qu'**une fois** :

   ```bash
   hostrix quorum --add cloud-2 --address cloud-2.example.com:7444 --save cloud-2.json
   ```

3. Sur ce serveur, vide de toute donnée, mettez le ticket (`install -m 0640 -g hostrix
   cloud-2.json /etc/hostrix/quorum.json`), effacez les autres copies, écrivez son `name`
   et son `address`, puis `ticket = "/etc/hostrix/quorum.json"`, et démarrez hostrixd.
4. `hostrix quorum`, ou la page **Régions**, dit qui dirige, qui suit et combien de
   serveurs peuvent encore être perdus.

**Où envoyer le trafic.** Seul celui qui dirige répond sur 80 et 443 ; les autres ferment
aussitôt chaque connexion. Mettez devant un répartiteur TCP qui vérifie
`https://<adresse de HOSTRIX>/health/leader` (200 sur celui qui dirige), ou changez le
DNS. Les nœuds et les régions le trouvent seuls : donnez-leur les trois adresses,
séparées par des virgules (`HOSTRIX_NODE_CONTROL`, `[region] control`).

**Ce qui est gardé.** Un changement demandé par l'API, le tableau de bord ou la ligne de
commande n'est confirmé qu'une fois chez une majorité : il survit. Ce que HOSTRIX fait de
lui-même (la fin d'un déploiement, les événements, les mesures) part chaque seconde : la
dernière peut être perdue. La base, les secrets et les clés, les certificats et les
plugins sont sur chaque serveur, et les builds y sont copiés quelques secondes après ;
les journaux, les images de conteneurs et les volumes restent où ils ont été faits.

> **Faites tourner les applications sur les nœuds ou dans les régions**, pas sur ces
> serveurs : celles d'un serveur perdu le sont avec lui. Celles des nœuds continuent
> tant que personne ne dirige ; le serveur qui prend la suite les redémarre, sans les
> reconstruire, et leur envoie les visiteurs. Si un build lui manque, il le refait depuis
> son commit.

**Celui qui est perdu, puis revient**, suit les autres : il ne reprend pas la main de
lui-même. Un autre dirige en moins de vingt secondes. Un serveur figé (une machine
virtuelle mise en pause, un disque bloqué) cesse de diriger, et s'arrête en se réveillant
plutôt que de répondre à la place du nouveau.

**Avant d'arrêter celui qui dirige** (mise à jour, redémarrage) : `hostrix quorum --lead
cloud-2`. Arrêté par systemd, il passe la main de lui-même. Mettez à jour d'abord ceux
qui attendent.

**Pour retirer un serveur** : `hostrix quorum --remove cloud-3`. Pour le faire revenir,
videz son `/var/lib/hostrix`, puis ajoutez-le à nouveau avec un nouveau ticket.

**Les autres sont perdus pour de bon ?** Celui qui reste attend, exprès. Assurez-vous que
les autres sont éteints et ne reviendront pas, puis :

```bash
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --quorum-alone
systemctl start hostrixd
```

Il continue avec ce qu'il a, et ses ordres passent avant ceux des serveurs d'avant. Videz
les autres avant de les ajouter à nouveau. Si tous sont perdus, restaurez [une
sauvegarde](operations.md#sauvegardes) ; celles de la base ont un dossier pour chaque fois
qu'un serveur a dirigé (`leader-…`, le dernier est le bon).

## Machines virtuelles

Pour ce qui n'est pas une application : un Linux à vous, ouvert par SSH, avec ses
processeurs, sa mémoire et son disque. HOSTRIX utilise QEMU et KVM ; il n'écrit pas
d'hyperviseur.

**Ce qu'il faut** : `/dev/kvm` sur le serveur. Un serveur dédié l'a ; un VPS ne l'a que si
son hébergeur permet la virtualisation imbriquée (`ls /dev/kvm` le dit). Puis QEMU et
passt, installés par l'installateur avec `HOSTRIX_MACHINES=1`, ou à la main :

```bash
apt install qemu-system-x86 qemu-utils passt      # Debian, Ubuntu (ARM64 : qemu-system-arm qemu-efi-aarch64)
usermod -aG kvm hostrix
```

Dans `/etc/hostrix/hostrix.toml`, dites ce que les machines peuvent prendre du serveur,
toutes ensemble, et laissez le reste aux applications :

```toml
[compute]
enabled = true
cpus = 4
memory_mib = 8192
disk_mib = 102400
listen = "0.0.0.0"   # leur SSH depuis partout ; 127.0.0.1 : depuis le serveur seulement
```

puis `systemctl restart hostrix-machines hostrixd`. Avec le pare-feu de HOSTRIX, ouvrez
aussi les ports : `open_tcp = [42000]` pour la première machine, 42001 pour la deuxième.

Ensuite, depuis la page **Machines** ou un terminal :

```bash
hostrix machines images
hostrix machines create web --image debian-13 --cpus 2 --memory 2048 --disk 20480 --key ~/.ssh/id_ed25519.pub
hostrix machines                       # leur état, et la commande ssh de chacune
hostrix machines resize web --memory 4096
hostrix machines stop web
hostrix machines usage web             # ce qu'elle prend au serveur en ce moment
hostrix machines console web           # quand SSH ne l'ouvre pas ; Ctrl-C pour quitter
hostrix machines snapshot web avant    # son disque, tel qu'il est maintenant
hostrix machines restore web avant --confirm web
hostrix machines remove web --confirm web
```

Ce qu'il est bon de savoir :

- **Les images** sont celles que publient les distributions (Debian, Ubuntu, AlmaLinux,
  Rocky Linux, Arch Linux), vérifiées avec la somme de contrôle qu'elles donnent. Ajoutez
  les vôtres avec `[[compute.images]]`.
- **Une machine prend des processeurs entiers**, et toutes ensemble jamais plus que ce que
  donne `[compute]` : sans place, une machine attend, et le dit. `PUT
  /v1/organizations/:org/capacity` limite une organisation.
- **Une mise à jour de HOSTRIX n'arrête aucune machine** : elles appartiennent à leur
  propre service, `hostrix-machines`. Arrêter ce service, ou le serveur, les éteint
  proprement ; elles repartent avec lui.
- **Elles sortent sur Internet ; de l'extérieur, seul leur SSH répond.** Elles n'atteignent
  pas ce qui écoute sur le `127.0.0.1` du serveur, mais elles atteignent ses réseaux privés,
  comme lui : ne donnez des machines qu'à des personnes de confiance. Pour un site dans une machine, utilisez
  un tunnel SSH, ou une application de HOSTRIX.
- **Leurs disques sont copiés ailleurs** chaque jour, si `[copies]` dit où :
  [Copies ailleurs](storage.md#copies-ailleurs). Ils ne sont pas dans la sauvegarde du
  serveur. Ils suivent le serveur vers
  [un autre VPS](install.md#changer-de-vps), sans leurs snapshots, s'il a la même
  architecture ; `hostrixd` dit celles qu'il laisse. Sans son disque, une
  machine est dite en échec ; elle n'est jamais refaite, vide, en silence.
- **La console** montre ce que la machine dit en démarrant, et prend ce que vous y tapez. Pour
  vous y connecter, il faut un mot de passe, et les images n'en ont aucun : donnez-en un
  d'avance, par SSH (`sudo passwd debian`). Les 64 derniers Kio sont gardés tant que `hostrixd`
  tourne ; ce qui est tapé n'est jamais écrit dans le journal d'audit.
- **Un snapshot** garde le disque à côté du disque (cinq au plus) : pour revenir en arrière
  après un essai, jamais une sauvegarde, il disparaît avec la machine. Pris en marche, c'est le
  disque d'un serveur dont on couperait le courant. Il est refusé s'il reste moins de place
  que ce que le disque occupe déjà. Revenir en arrière coupe la machine, et ce que son disque
  contient depuis est perdu.
- **En microVM** (`microvm = true` dans `[compute]`), elles n'ont ni bus PCI ni écran : moins
  de QEMU à attaquer de l'intérieur. Il leur faut KVM et x86_64 ; essayé avec Debian 13
  seulement.
- **Sans KVM, ou pour plus de place**, une machine peut être un serveur d'un hébergeur : voir
  plus bas.
- Essayé pour de vrai avec une machine Debian 13, sur un serveur Ubuntu 24.04 en x86_64. Les
  autres systèmes, les autres images et ARM64 ne sont pas encore essayés.

### Des disques à part

Ce qui doit survivre à une machine se met sur un disque à part : une machine l'a, puis une
autre, sans être arrêtée, et la supprimer ne le supprime pas. Sur la page **Machines**, ou :

```bash
hostrix disks create data --size 20480 --machine web
hostrix disks                                  # lesquels il y a, et où leur machine les trouve
hostrix disks grow data --size 40960            # sa machine en marche ou non
hostrix disks detach data                    # démontez-le d'abord dans la machine
hostrix disks attach data other
hostrix disks snapshot data avant
hostrix disks remove data --confirm data
```

Dans la machine, il est à `/dev/disk/by-id/virtio-data`, vide la première fois :

```bash
sudo mkfs.ext4 /dev/disk/by-id/virtio-data
echo '/dev/disk/by-id/virtio-data /data ext4 defaults,nofail 0 2' | sudo tee -a /etc/fstab
sudo mkdir -p /data && sudo mount /data
```

- **Une seule machine à la fois** : un disque passe à une autre une fois que la première l'a
  lâché. Une machine en a quatre au plus, en plus du sien.
- **Il grandit en marche** ; agrandissez ensuite son système de fichiers dans la machine
  (`sudo resize2fs /dev/disk/by-id/virtio-data`).
- **Ses snapshots** ne prennent que ce qui change ensuite. Pour y revenir, arrêtez sa machine
  ou détachez-le. Comme lui, ils restent sur ce serveur : ce n'est pas une sauvegarde ;
  ses [copies ailleurs](storage.md#copies-ailleurs) en sont une.
- **Une microVM** prend et rend ses disques en redémarrant.
- Il est sur le même serveur que sa machine, prend sa part de ce que donne `[compute]`, compte
  dans ce que l'organisation peut avoir, et suit le serveur vers
  [un autre VPS](install.md#changer-de-vps), quelle que soit l'architecture, sans ses
  snapshots. Les machines d'un hébergeur n'en ont pas.

### Des réseaux privés

Les machines d'un même réseau se joignent par leur adresse et par leur nom, à l'écart
d'internet, quel que soit leur système. Sur la page **Machines**, ou :

```bash
hostrix networks create office 10.1.0.0/16
hostrix networks group office data                    # qui peut parler à qui
hostrix networks allow office data tcp:5432 --with group:default
hostrix networks join office web
hostrix networks join office db --group data          # en marche ou non
hostrix networks check office web db tcp:22           # ce qui le refuse, s'il y a lieu
hostrix networks show office
```

Depuis `web`, l'autre s'appelle `db.internal` : `psql -h db.internal`.

- **Les adresses** sont à votre choix (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16,
  100.64.0.0/10). Chaque machine garde la sienne, donnée par HOSTRIX ou demandée
  (`--address`). `hostrix networks subnet` les découpe.
- **Les groupes** disent ce qui entre et ce qui sort ; les réponses passent toujours. Dans
  `default`, tout le réseau entre, et rien d'autre. Une
  règle retirée arrête ce qui est en cours.
- **Une route** mène à des adresses au-delà, par l'une des machines
  (`hostrix networks route office 192.168.7.0/24 gate`) : un VPN à vous, par exemple.
- **Une entrée** laisse venir du dehors : un port du serveur, et une machine ou un groupe
  derrière (`hostrix networks open office web 0.0.0.0:20080 80 --to group:web`). Chacune a
  son tour, celles qui ne répondent plus sont laissées de côté jusqu'à ce qu'elles
  répondent ; `--from` dit qui peut entrer, `--udp` est pour l'UDP. Les machines voient
  l'adresse de leur routeur, pas celle du visiteur. Dites d'abord où peuvent être les
  entrées : `entrances` dans [`[compute]`](configuration.md#compute), puis ouvrez les ports
  dans le pare-feu. Une adresse de plus, donnée par votre hébergeur, marche de même :
  `203.0.113.5:80`.
  Ce qu'elle porte n'est pas lu : HTTPS est l'affaire des machines.
- **D'autres noms** : `hostrix networks name office api group:web` donne `api.internal`,
  toutes les machines du groupe tour à tour ; `api.example.com` marche aussi, et n'est alors
  celui-là que pour les machines du réseau.
- **Deux réseaux ne se rencontrent jamais**, de la même organisation ou non, et peuvent
  avoir les mêmes adresses. Une machine ne peut prendre ni l'adresse ni le nom d'une autre.
  Elle est dans un seul réseau à la fois.
- **Internet reste sur son autre carte** : le réseau privé n'y porte rien. Il est en IPv4,
  sans diffusion.
- HOSTRIX porte lui-même les paquets, sans privilège ni règle dans le noyau : il prend un
  peu du processeur quand il en passe beaucoup. Pendant que `hostrixd` redémarre, les
  machines renvoient ce qui s'est perdu ; rien n'est coupé.
- Les machines d'un hébergeur n'y sont pas.
- Essayé pour de vrai entre deux machines Debian 13, Ubuntu 24.04 et AlmaLinux 10, en
  x86_64, sans KVM : sa vitesse sur un vrai serveur n'est pas encore mesurée.

### Depuis un téléphone, ou depuis une autre région

Un téléphone, un ordinateur ou un autre réseau entre dans un réseau privé par WireGuard,
de n'importe où. Dites d'abord où se trouve ce serveur, dans
[`[compute]`](configuration.md#compute), et ouvrez ce port dans le pare-feu, **en UDP** :

```toml
[compute]
vpn = "cloud.example.com:51820"
```

```bash
hostrix networks device office phone              # un code que le téléphone scanne
hostrix networks device office laptop --file laptop.conf
hostrix networks unlink office phone              # perdu : dehors aussitôt
```

- Sur la page **Machines**, « Faire entrer un appareil » montre le même code, et enregistre
  le fichier quand c'est le téléphone que vous avez en main. L'application à installer est
  WireGuard elle-même.
- **La clé de l'appareil est faite ici, montrée une fois et gardée nulle part.** Celle qu'un
  appareil a faite y reste : donnez ce qui le fait reconnaître avec `--key`.
- L'appareil est un membre comme les autres : une adresse, un nom (`phone.internal`), des
  groupes. Les règles valent pour lui, dans les deux sens. Seul le réseau passe par le VPN,
  pas le reste de son internet.
- **Deux régions, deux serveurs** : chacun dit ce qu'il est, et apprend ce qu'est l'autre.
  Rien là-dedans n'est un secret.

  ```bash
  paris$ hostrix networks link office             # dit quoi taper à Tokyo
  tokyo$ hostrix networks link office paris 'CLÉ@paris.example.com:51820/10.1.0.0/16'
  ```

  Puis de même de Tokyo vers Paris. Les deux réseaux ont des adresses différentes. Les
  machines se joignent par adresse dès que les règles laissent entrer l'autre réseau :
  `hostrix networks allow office default tcp:5432 --with 10.1.0.0/16`. Pour un nom, donnez-en
  un à l'adresse : `hostrix networks name office db-paris 10.1.0.3`. Chaque région garde ses
  règles, et continue seule quand l'autre n'est plus là.
- Les machines apprennent une nouvelle route en deux minutes au plus.
- Les clés suivent le serveur quand il déménage ; si son nom ne change pas, les appareils
  ne s'aperçoivent de rien.
- Essayé avec le WireGuard de ses auteurs, et entre deux réseaux, sur une même machine ;
  jamais encore avec un téléphone en main, ni entre deux serveurs éloignés.

### Des machines chez un hébergeur

HOSTRIX peut aussi demander un serveur à un hébergeur, et s'en occuper comme des autres :
même page, mêmes commandes. Celui qu'il connaît est Hetzner Cloud.

```toml
[compute.providers.cloud]
kind = "hetzner"
location = "fsn1"
cpus = 8
memory_mib = 16384
disk_mib = 163840
```

Son jeton (d'un projet à part, avec le droit d'écrire) va dans `/etc/hostrix/hostrix.env` :
`HOSTRIX_COMPUTE__PROVIDERS__CLOUD__TOKEN=…`. Avec `cpus = 0` dans `[compute]`, aucune
machine n'est créée sur ce serveur : il n'a besoin ni de KVM ni de QEMU. Puis :

```bash
hostrix machines hosts
hostrix machines create web --host cloud --image debian-13 --cpus 2 --memory 4096 --disk 40960 --key ~/.ssh/id_ed25519.pub
```

- **Vous payez chacune à l'hébergeur jusqu'à sa suppression, même arrêtée.** Une machine n'y
  va donc que si on le nomme, et si la personne peut changer les réglages
  (`manage_settings`) ; toutes ensemble restent dans ce que permet la section.
- L'hébergeur a ses propres tailles : HOSTRIX prend la moins chère qui a ce que vous
  demandez, la machine peut donc avoir plus.
- Une machine dont le disque a grandi ne peut pas revenir à une plus petite : c'est la règle
  de l'hébergeur.
- Son SSH répond sur le port 22 de sa propre adresse, depuis partout : HOSTRIX ne met pas de
  pare-feu devant elle.
- Ses images sont celles de l'hébergeur. Les vôtres (`[[compute.images]]`) et Arch Linux n'y
  sont pas.
- Écrit d'après l'API que publie l'hébergeur et testé contre une copie ; pas encore essayé
  avec un vrai compte. Commencez par une petite machine, et regardez sa console.
