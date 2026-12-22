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
