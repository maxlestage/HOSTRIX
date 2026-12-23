# Plusieurs serveurs

Deux façons, pour deux besoins :

| | Ce que cela donne |
| --- | --- |
| **Des serveurs côte à côte** | Chacun son HOSTRIX, ses applications, ses sauvegardes ; une ligne de commande et un téléphone pour tous |
| **Un cluster** | Un HOSTRIX qui fait aussi tourner des applications sur d'autres machines, les surveille et les met à jour |

> **Ce qu'un cluster n'est pas.** Le proxy, la base et les builds restent sur la
> machine de `hostrixd` : perdre un nœud déplace ses instances, perdre cette
> machine arrête les sites. Pour y être prêt, des
> [sauvegardes envoyées ailleurs](operations.md#sauvegardes) et un serveur où les
> restaurer.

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

Sur le serveur, dans `hostrix.toml`, puis redémarrez hostrixd et faites
`systemctl reload hostrix-agent` :

```toml
[cluster]
listen = "0.0.0.0:7443"

[firewall]
open_tcp = [7443]
```

1. Enregistrez la machine. La réponse n'est donnée qu'**une fois** et contient
   ses clés :

   ```sh
   hostrix api POST /v1/nodes --data '{"name":"node-1"}' > node.json
   ```
2. Sur la machine, de la même architecture, avec `hostrix-node` et son service
   tirés de l'archive de HOSTRIX, en root :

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
3. `hostrix nodes` dit `online`.

Il n'ouvre aucun port : il appelle le serveur, en TLS mutuel, et se reconnecte
tout seul.

| Pour | Commande |
| --- | --- |
| Le mettre à l'écart, avant un arrêt | `hostrix api POST /v1/nodes/node-1/drain` |
| Le reprendre, aussi après une perte | `hostrix api POST /v1/nodes/node-1/reintegrate` |
| Dire ce qu'il est | `hostrix api PUT /v1/nodes/node-1/labels --data '{"labels":{"disk":"nvme"}}'` |
| Le révoquer, pour de bon | `hostrix api DELETE /v1/nodes/node-1` |

Un nœud silencieux depuis 30 secondes est perdu : une alerte le dit. Les
[mises à jour](operations.md#mises-à-jour) prennent les nœuds un par un, avant le
serveur. Réglages : [`[cluster]`](configuration.md#cluster).

### Une application sur les nœuds

Son `hostrix.toml` le demande ; sans cela, elle reste sur le serveur :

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
nœud peut joindre. HOSTRIX installe seul Node.js, Go, Rythme et Facile sur un
nœud ; Python, Ruby, PHP, Java et .NET doivent y être installés, comme sur le
serveur. Ses instances tournent sous l'utilisateur du nœud, sans service systemd
pour chacune.
