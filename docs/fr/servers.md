# Plusieurs serveurs

Deux façons, qui ne font pas la même chose aujourd'hui :

| | Ce que cela donne |
| --- | --- |
| **Des serveurs côte à côte** | Chacun son HOSTRIX, ses applications, ses sauvegardes ; une ligne de commande et un téléphone pour tous |
| **Un cluster** | Un HOSTRIX qui connaît d'autres machines, les surveille et les met à jour. **Il n'y déploie pas encore** |

> **Où en est le cluster.** Les instances des applications tournent toutes sur la
> machine de `hostrixd`. Un nœud rejoint, est suivi, dit ce qu'il pourrait
> prendre, est mis à jour ; aucun déploiement ne lui est envoyé, et le proxy ne
> lui envoie aucune requête. Perdre la machine de `hostrixd` arrête les
> applications : pour y être prêt, des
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
| Dire ce qu'il est | `hostrix api PUT /v1/nodes/node-1/labels --data '{"labels":{"region":"eu"}}'` |
| Le révoquer, pour de bon | `hostrix api DELETE /v1/nodes/node-1` |

Un nœud silencieux depuis 30 secondes est perdu : une alerte le dit. Les
[mises à jour](operations.md#mises-à-jour) prennent les nœuds un par un, avant le
serveur. Réglages : [`[cluster]`](configuration.md#cluster).
