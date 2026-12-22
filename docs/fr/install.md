# Installation

[Documentation](README.md) · [English](../en/install.md) · [Español](../es/install.md)

## Le serveur

- Debian 13 ou Ubuntu 26.04 LTS, x86_64 ou ARM64, fraîchement installé.
- 2 Go de mémoire au moins (4 Go pour construire en conteneurs), 20 Go de disque.
- Ports 22, 80 et 443 joignables ; un domaine dont les enregistrements pointent
  vers le serveur si les applications doivent avoir des certificats.

## L'installateur

En root :

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh | bash
```

Il vérifie le système, installe `ca-certificates`, `curl`, `tar` et
`nftables`, crée l'utilisateur système `hostrix` (sans connexion), télécharge la
dernière version et la vérifie avec ses `SHA256SUMS`, l'installe, écrit la
configuration s'il n'y en a pas, la vérifie, et démarre les services.

Réglages, donnés en variables avant `bash` :

| Variable | Effet |
| --- | --- |
| `HOSTRIX_EMAIL=vous@example.com` | Crée aussi le compte propriétaire ; le mot de passe est demandé |
| `HOSTRIX_PASSWORD=…` | Le mot de passe, quand personne ne peut le taper (12 caractères ou plus) |
| `HOSTRIX_NAME="Votre nom"` | Le nom du propriétaire (`Owner` par défaut) |
| `HOSTRIX_DOCKER=1` | Installe aussi Docker, pour les applications en conteneurs |
| `HOSTRIX_FIREWALL=1` | Active le pare-feu dans une nouvelle configuration, avec les ports d'écoute du serveur SSH |
| `HOSTRIX_ARCHIVE=/chemin.tar.gz` | Installe cette archive (faite par `scripts/package.sh`) au lieu de télécharger |
| `HOSTRIX_URL=https://…` | Où se trouvent l'archive et ses `SHA256SUMS` |
| `HOSTRIX_START=0` | Installe sans démarrer les services |
| `HOSTRIX_ANY_OS=1` | Essaie un autre système, à vos risques |

## Ce qui est installé

| Chemin | Quoi |
| --- | --- |
| `/usr/local/bin/hostrixd`, `/usr/local/bin/hostrix-agent` | Les programmes |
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

Si `HOSTRIX_EMAIL` n'a pas été donné :

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --config /etc/hostrix/hostrix.toml --create-owner vous@example.com --name "Votre nom"
systemctl start hostrixd
```

Le mot de passe est lu sur la première ligne de l'entrée (ou dans
`HOSTRIX_OWNER_PASSWORD`), jamais sur la ligne de commande.

## Le tableau de bord

hostrixd écoute sur `127.0.0.1:7070`, hors d'atteinte de l'extérieur. Depuis
votre ordinateur :

```sh
ssh -L 7070:127.0.0.1:7070 root@votre-serveur
```

puis <http://localhost:7070>. Pour l'atteindre plutôt sur un domaine à lui,
placez-le derrière un proxy qui transmet ce domaine à `127.0.0.1:7070`, et
réglez `api.public_url` et `api.trust_proxy = true`.

Ce qu'il montre et ce qu'il fait :

- **Des pages** : la vue d'ensemble, les applications (déploiements, journaux,
  supervision, domaines, secrets), les nœuds d'un cluster (vider, réintégrer),
  les alertes (incidents, ce qui est parti vers chaque canal, un test), le
  serveur, les runtimes installés, NUAGE (la base embarquée, son chiffrement,
  sa sauvegarde), les utilisateurs.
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
  sans réseau, pour dire que le serveur est injoignable ; rien de ce que
  répond l'API n'est gardé sur l'appareil.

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
2. Lancez l'installateur de la nouvelle version. Il remplace aussi les services,
   ce dont le bac à sable des builds a besoin.
3. Avec `[updates] auto = true`, réglez d'abord `[updates] public_keys` : sans
   cela, la configuration est refusée. Les mises à jour sont désormais signées.
4. `hostrixd --doctor` dit ce qui reste à faire.

D'une version suivante à l'autre, la précédente démarre toujours sur la base :
une mise à jour qui échoue revient en arrière toute seule.

## Désinstallation

```sh
systemctl disable --now hostrixd hostrixd.socket hostrix-agent
nft delete table inet hostrix
rm /etc/systemd/system/hostrixd.service /etc/systemd/system/hostrixd.socket /etc/systemd/system/hostrix-agent.service
rm /usr/local/bin/hostrixd /usr/local/bin/hostrix-agent
rm -r /usr/share/hostrix
```

`/etc/hostrix`, `/var/lib/hostrix` et `/var/lib/hostrix-agent` contiennent la
configuration et les données : ne les supprimez qu'une fois en possession d'une
sauvegarde dont vous n'avez plus besoin.
