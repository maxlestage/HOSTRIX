# Architecture

Ce qui tourne sur un serveur, qui a le droit de quoi, et ce que devient un push.
Pour les crates et les règles du code, voir
[ARCHITECTURE.md](../ARCHITECTURE.md) (en anglais).

```
 GitHub ──push──▶ hostrixd ───────────────────────────────┐
                  │ detect → build (sandbox) → artifact    │
 visitor ─443──▶  │ proxy ─▶ instances (native or Docker)  │
                  │ database · secrets · backups           │
 dashboard,       │ monitor → repair → alerts ─▶ plugins   │
 CLI, SDK ─API─▶  └───────┬───────────────────────┬────────┘
                          │ socket                │ mutual TLS
                    hostrix-agent (root)     hostrix-node (others)
```

## Les programmes

| Programme | Tourne en | Ce qu'il fait |
| --- | --- | --- |
| `hostrixd` | `hostrix`, sans privilège | Tout HOSTRIX : l'API, le tableau de bord, le proxy, les builds, les déploiements, la surveillance, les sauvegardes |
| `hostrix-agent` | root, peu de capacités | Seulement ce qui demande root : le pare-feu, les bannissements, les services systemd des applications, les mises à jour |
| `hostrix-node` | `hostrix`, sans privilège | Sur [une autre machine](servers.md) : il appelle hostrixd, et n'écoute sur rien |
| `hostrix` | vous | La [ligne de commande](cli.md), sur votre ordinateur |

Deux parties dans hostrixd, qui ne se parlent que par une interface : le
**Control Plane** décide (API, base, déploiements), le **Data Plane** fait
tourner les instances (ports, processus, conteneurs, santé).

## Les six plans

| Plan | Ce qu'il fait |
| --- | --- |
| Contrôle global | Les organisations, les projets, les régions, les quotas : ce qui est vrai partout |
| Contrôle régional | Les déploiements, les nœuds, les réparations d'une région |
| Sécurité | Les comptes, les droits, les secrets, l'isolation |
| Calcul | Ce qui construit et fait tourner les applications |
| Données | La base, les volumes, les sauvegardes |
| Réseau et périphérie | Le proxy, les domaines, les certificats, le pare-feu |

**Un seul serveur suffit** : les six y tournent ensemble. Il est à lui seul la
région `local`, avec la zone `local-a`, créées au premier démarrage : il n'y a
rien à régler, et les applications déjà là n'ont rien à changer.

Une règle les tient, vérifiée à chaque changement du code : rien de ce qui sert
ne dépend de ce qui décide. Perdre un contrôle n'arrête donc pas une application
déployée.

## Régions, zones et ressources

Une **région** est un lieu, une **zone** une partie de ce lieu qui tombe en panne
seule. Elles se créent sur la page **Régions** du tableau de bord ou par
l'[API](api.md) (`/v1/regions`), et `PUT /v1/nodes/:name/zone` dit où est un nœud.
Une application [choisit ses régions, ses pays et ce qui sépare ses
instances](servers.md#choisir-la-région-le-pays-et-séparer-les-instances).

HOSTRIX suit l'état d'une région par ses nœuds : `degraded` quand certains ne
répondent plus, `unreachable` quand aucun ne répond, `active` dès leur retour.
Chaque passage est un événement (`region_changed`).

## Ce que la base garantit

Tout ce que HOSTRIX sait est dans NUAGE, une base chiffrée intégrée à `hostrixd`.
Des essais le vérifient à chaque changement du code :

- **Tout ou rien** : ce qu'une transaction écrit se voit en entier ou pas du tout,
  même si le serveur est coupé au milieu.
- **L'une après l'autre** : une transaction qui a lu une table changée depuis est
  refusée, puis refaite. Deux décisions qui se contredisent ne passent jamais toutes
  les deux.
- **Confirmé veut dire gardé** : rien n'est confirmé, ni même montré, avant d'être sur
  le disque.
- **Une sauvegarde est un instant de la base** : elle peut être en retard, jamais
  incohérente.
- **Un seul `hostrixd` à la fois** ouvre la base ; un second est refusé.

Une limite : à lui seul, NUAGE ne reconnaît pas deux copies de la même base. Un serveur restauré ailleurs **pendant que l'ancien tourne
encore** ferait perdre, sans un mot, ce que l'un des deux a confirmé. Arrêtez toujours
l'ancien serveur avant de restaurer sa sauvegarde sur un autre.

## Le Control Plane sur plusieurs serveurs

NUAGE n'écrit que sur un serveur. À plusieurs ([mode
d'emploi](servers.md#le-control-plane-sur-plusieurs-serveurs)), les serveurs élisent celui
qui ouvre la base (Raft, en TLS mutuel) ; son journal et ses clés vont chez tous, et un
changement n'est confirmé qu'une fois chez une majorité.

- **Jamais deux qui dirigent** : celui qui n'entend plus une majorité s'arrête aussitôt,
  au moins une seconde avant qu'un autre puisse être élu. Toutes ses tâches s'arrêtent
  avec lui.
- **Chacun a un numéro**, plus grand que ceux d'avant. Les nœuds et les régions le
  retiennent sur leur disque, et n'obéissent pas à un serveur qui en a un plus petit, même
  revenu d'une longue pause.
- **L'élu part de ce que la majorité a**, jamais de sa propre copie : ce que l'ancien
  n'avait pas confirmé ne revient pas.
- **Les builds** vont à côté, copiés par les serveurs qui attendent et vérifiés par leur
  SHA-256 : de gros fichiers ne retardent pas ce qui est confirmé.
- Des tests coupent, ralentissent, perdent et redémarrent des serveurs au hasard et
  vérifient ces règles ; trois vrais `hostrixd` et un nœud font tout le parcours
  à chaque changement du code.

## Les régions qui vivent seules

Une région peut être un HOSTRIX complet, joint à un serveur **global** ([comment
faire](servers.md#un-serveur-complet-par-région)). C'est elle qui se connecte, en TLS 1.3
mutuel ; chaque message est en plus signé, numéroté et daté, donc ni changé ni
rejoué. Son certificat ne peut pas servir à un nœud, ni celui d'un nœud à une
région ; il est renouvelé par la liaison avant sa fin.

Ce que la région fait tourner fait foi : le serveur global garde ce qu'elle en a dit
en dernier, et ne la corrige jamais de lui-même. Un ordre dit le commit qui servait
quand il a été décidé ; si la région a changé entre-temps, elle le refuse et le dit.
Elle n'envoie ni secret, ni variable, ni ligne de journal.

Tout ce que le cloud gère suit un même modèle : un identifiant (UUID v7) qui dit
ce que c'est (`reg_…`, `vol_…`), une organisation, un état, une version, et qui l'a
créé puis changé.

- **Refaire sans risque** : avec un en-tête `Idempotency-Key`, une demande
  envoyée deux fois n'est faite qu'une fois. La clé est gardée sept jours.
- **Un conflit se voit** : avec `version`, une demande est refusée (409) si
  quelqu'un a changé la ressource entre-temps.
- **Un quota tient**, même quand plusieurs demandes arrivent à la fois :
  `PUT /v1/organizations/:org/capacity` limite le processeur, la mémoire, le
  disque et le nombre de chaque ressource du cloud. Les limites d'applications,
  de projets et de membres restent dans `/quotas`.

## D'un push à une release

1. GitHub appelle `/webhooks/github` ; sa signature est vérifiée, le déploiement
   mis en file.
2. Le commit est récupéré, le type de projet détecté, ses besoins comparés à ce
   qui est réglé.
3. Il est construit dans un bac à sable : aucun secret sauf ceux des builds,
   processeur, mémoire et temps limités.
4. Le résultat est un artefact, gardé avec son empreinte : le même commit n'est
   pas construit deux fois, et un retour arrière ne construit rien.
5. De nouvelles instances démarrent à côté de celles qui servent, et doivent
   répondre.
6. Le proxy passe des unes aux autres d'un coup, ou par paliers (canari) ; les
   anciennes finissent leurs requêtes, puis s'arrêtent.
7. Au premier échec, rien ne change pour les visiteurs.

## Ce qui est gardé, et où

| Où | Quoi |
| --- | --- |
| `/etc/hostrix` | La configuration et ses secrets : à vous, jamais réécrits |
| `/var/lib/hostrix/db` | La base, chiffrée : applications, utilisateurs, releases, journal d'audit |
| `/var/lib/hostrix/secrets` | Les clés : sans elles, ni la base ni les secrets ne se lisent |
| `/var/lib/hostrix/volumes` | Les fichiers des applications |
| `/var/lib/hostrix/backups` | Les sauvegardes de ce serveur, à envoyer aussi ailleurs |
| `/var/lib/hostrix/plugins` | Les paquets des plugins, et ce qui a été approuvé |

Les builds, les dépôts et les artefacts se refont à partir des commits.

## À qui l'on fait confiance

- **Aux applications**, non : chacune est limitée, tenue à l'écart des fichiers
  de HOSTRIX et, si on le demande, des autres
  ([comment](operations.md#applications-cloisonnées)).
- **À un build**, non : il exécute le code de ses dépendances, dans un bac à
  sable.
- **À un plugin**, non : signé, approuvé, dans un bac à sable sans réseau
  ([comment](operations.md#plugins)).
- **Un nœud** est reconnu à son certificat, et peut être révoqué ; il ne prend
  que des mises à jour signées par une clé des versions.
- **Un utilisateur** a un rôle, sur le serveur, une organisation ou une
  application ([lesquels](operations.md#utilisateurs-et-sécurité)) ; ce qu'il fait est dans le
  journal d'audit.
