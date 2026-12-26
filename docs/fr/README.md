# Documentation de HOSTRIX

HOSTRIX fait d'un serveur Linux une plateforme pour vos applications : poussez
sur GitHub, et HOSTRIX construit, déploie, route, sécurise et surveille votre
code, sans aucun autre service à faire tourner. C'est un seul programme,
`hostrixd`, plus un petit agent qui tourne en root, `hostrix-agent`, pour le
pare-feu et les mises à jour.

[English](../en/README.md) · [Español](../es/README.md)

## Pages

| Page | Contenu |
| --- | --- |
| [Installation](install.md) | Le serveur, l'installateur, les services, les mises à niveau |
| [Configuration](configuration.md) | Chaque section de `/etc/hostrix/hostrix.toml` |
| [Applications](apps.md) | Déployer, le `hostrix.toml` d'un dépôt, domaines, secrets, journaux |
| [Exploitation](operations.md) | Sauvegardes, surveillance, alertes, sécurité, pare-feu, mises à jour, dépannage |
| [Architecture](architecture.md) | Les programmes, le chemin d'un push, ce qui est gardé et où, à qui l'on fait confiance |
| [Stockage](storage.md) | Les bases de données des applications ; les buckets, pour les programmes qui parlent S3 |
| [Services](services.md) | Installés en un clic : un coffre à mots de passe, une surveillance, un blog ; ceux que d'autres publient |
| [Facturation](billing.md) | Ce que chaque chose consomme, jour par jour, pour le serveur et chaque organisation |
| [Recommandations](advice.md) | Ce qui pourrait aller mieux, ce que cela coûterait, et ce que changerait un nœud perdu |
| [Plusieurs serveurs](servers.md) | Des serveurs côte à côte, un cluster et ce qu'il fait aujourd'hui |
| [API](api.md) | Authentification, chaque route, événements en direct |
| [Ligne de commande](cli.md) | `hostrix` : connexion, plusieurs serveurs, chaque commande, scripts |

## En cinq minutes

1. Un VPS de n'importe quel hébergeur, sous un Linux courant (x86_64 ou ARM64 ; [lesquels](install.md#le-serveur)), et un accès SSH en root.
2. Installez, avec Docker et le pare-feu :

   ```sh
   curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh \
     | HOSTRIX_EMAIL=vous@example.com HOSTRIX_DOCKER=1 HOSTRIX_FIREWALL=1 bash
   ```

   Le mot de passe du compte propriétaire est demandé.
3. Ouvrez le tableau de bord par un tunnel SSH, depuis votre ordinateur :

   ```sh
   ssh -L 7070:127.0.0.1:7070 root@votre-serveur
   ```

   puis <http://localhost:7070>, et connectez-vous.
4. Créez une application, liez son dépôt GitHub, poussez : elle est construite,
   déployée et joignable à `<nom>.<domains.base>`, avec un certificat.

## Comment l'ensemble s'articule

- **hostrixd** (utilisateur `hostrix`, sans privilège) : l'API et le tableau de
  bord (`127.0.0.1:7070`), le proxy inverse (ports 80 et 443, tenus par systemd
  via `hostrixd.socket`), les constructions, les déploiements, les contrôles de
  santé, les journaux, les métriques, les sauvegardes, les alertes. Son état est
  une base de données embarquée et chiffrée dans `/var/lib/hostrix`.
- **hostrix-agent** (root, droits réseau seulement) : le pare-feu nftables, le
  bannissement des attaquants SSH, les mises à jour de HOSTRIX lui-même.
- **Le tableau de bord** : Egui compilé en WebAssembly, servi par hostrixd,
  utilisable et installable sur un téléphone, en français, anglais et espagnol.

La conception est décrite dans [ARCHITECTURE.md](../ARCHITECTURE.md) ; le
contrat de l'API dans [openapi.json](../openapi.json).
