# Ce qui est consommé, et ce que cela coûte

HOSTRIX compte ce que prend chaque chose, pour tout le serveur et pour chaque
[organisation](operations.md#organisations). Le compte se fait ici, sans rien
demander à un fournisseur de paiement.

## Ce qui a été consommé

```sh
hostrix consumption                              # ce mois-ci, chose par chose
hostrix consumption --org acme --month 2026-11   # une organisation, un autre mois
hostrix consumption --from 2026-11-01 --to 2026-11-15 --days
```

| Quoi | Comment cela compte |
| --- | --- |
| Application | Ce qui a été mesuré : son processeur, sa mémoire, ses volumes, ses requêtes, et les octets échangés avec ses visiteurs |
| Machine | Ce qui lui a été donné, utilisé ou non ; son disque seul quand elle est arrêtée |
| Base de données | De même, une fois de plus pour chaque copie déjà en place |
| Disque | Sa taille |
| Bucket | Ce qu'il contient, toutes les versions de ses objets, regardé une fois par heure, et ce qui y a été envoyé et lu |
| Sauvegardes | Ce que prennent celles d'une application, d'une base, d'un disque ou d'un bucket, sur chaque destination, regardé une fois par heure |

- **Le trafic** : le contenu de ce que les visiteurs envoient et reçoivent, compressé quand il
  l'est ; ni les en-têtes, ni ce qu'un [edge](servers.md) répond depuis son cache, ni ce
  qu'une application demande elle-même à d'autres. Celui des machines et des bases n'est pas
  compté.
- **Les sauvegardes** : un morceau de disque ou de bucket qui n'a pas changé est gardé une
  seule fois pour toutes ses copies, qui comptent donc pour la dernière seule. Les
  instantanés des machines ne comptent pas.
- **Des heures** : une heure de cœur, c'est un cœur pendant une heure, ou deux pendant une
  demi-heure. La mémoire et le disque comptent en heures de Gio.
- **Cela reste** : ce qui a été supprimé, ou est passé à une autre organisation, compte
  toujours là où c'était, jusqu'à ce moment. Les jours sont gardés pour de bon, dans la base
  et ses sauvegardes.
- **Ce qui n'a pas été vu n'est pas compté** : ni le temps où ce serveur était arrêté, au-delà
  de quinze minutes, ni ce qui ne fonctionne pas. Une machine ou une base qui n'arrive pas à
  démarrer compte pour son disque seul, et ce qui attend de la place compte pour la taille
  qu'il a encore. Les dernières minutes avant la suppression d'une machine, d'une base, d'un
  disque ou d'un bucket peuvent manquer (cinq, une heure pour un bucket), comme celles d'avant
  un arrêt brutal de ce serveur.
- Les volumes d'une application comptent aussi quand elle dort ou est arrêtée.
- Les jours sont en UTC.

`GET /v1/consumption` et `GET /v1/organizations/:org/consumption` disent la même chose, avec
des nombres entiers à additionner (`cpu_milli_secs`, `memory_mib_secs`, `disk_mib_secs`) à
côté des heures. Il faut `view_metrics` sur ce qui est demandé : le rôle **billing** l'a. Ce
qu'une [règle d'accès](operations.md#programmes-jetons-limités-règles-daccès) cache à qui demande n'y est pas.
