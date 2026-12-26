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

## Ce que cela coûte

```sh
hostrix billing settings --seller "Acme Hébergement" --tax 20 --currency EUR
hostrix billing set-prices --cpu 0.01 --memory 0.004 --disk 0.08 --traffic 0.01 --requests 0.20
hostrix billing set-prices --kind database --cpu 0.02   # les bases ont les leurs
hostrix billing bill acme                               # où en est ce mois
```

Un prix est celui d'un cœur pendant une heure, d'un Gio de mémoire pendant une heure, d'un Gio de
disque pendant un mois de 730 heures, d'un Gio envoyé, et d'un million de requêtes. Ce qui est
reçu est gratuit. Sans prix, rien ne coûte rien.

- **À partir d'un jour** : `--since 2027-01-01` prépare des prix, `hostrix billing drop-prices`
  les reprend tant qu'ils ne s'appliquent pas. Les jours d'avant gardent les prix qu'ils
  avaient. Seuls les premiers peuvent commencer dans le passé.
- **Par sorte** : applications, machines, bases, disques, buckets et sauvegardes peuvent avoir
  chacun leurs prix, les cinq, à la place des autres.
- **Arrondi** : chaque chose est calculée au millionième sur le mois ; la somme est arrondie au
  centime, une seule fois. L'API donne des nombres entiers, en millionièmes de la monnaie.

Ce qu'il y a à payer est calculé dans cet ordre : ce qui a été consommé, moins ce que la formule
comprend, plus ce que coûte la formule, moins la remise, moins les crédits, plus les taxes.

## Formules, crédits et remises

```sh
hostrix billing set-plan small --monthly 20 --included 25
hostrix billing subscribe acme small
hostrix billing credit acme 10 --reason "La panne du 3" --expires 2027-03-31
hostrix billing discount acme 15 --reason "Association" --until 2027-06
hostrix billing show acme
```

- **Une formule** coûte tant par mois et comprend tant de consommation. Les mois sont entiers :
  une première formule vaut pour le mois en cours, une autre commence avec le suivant. Modifier
  une formule ne change rien pour qui l'a déjà.
- **Un crédit** est utilisé quand un mois est clos, le premier à finir d'abord. Il paie avant les
  taxes. D'ici là, il compte pour le plus ancien des mois qui ne sont pas clos : aucun mois ne montre
  ce qu'un autre prend.
- **Une remise** porte sur la formule et sur ce qui a été consommé, d'un mois à un autre. Une remise
  pour un temps prend la place de celle qu'il y avait, qui revient après.

Seul qui gère les organisations du serveur (`manage_organizations`) fixe les prix et donne tout
cela : l'administrateur d'une organisation ne peut pas lui donner de crédit.

## Factures

```sh
hostrix billing close 2026-11                 # une facture pour chaque organisation
hostrix billing invoices --month 2026-11
hostrix billing invoice 2026-00001 --format html > facture.html
```

Clore un mois, à partir de deux heures après sa fin (UTC), fait une facture pour chaque
organisation qui a consommé ou souscrit quelque chose. Elle ne change plus, quoi que deviennent
les prix, qui facture ou l'organisation : une organisation supprimée reçoit encore la facture de son
dernier mois, à son nom. Les numéros se suivent dans chaque année, celle du jour
où elle est close. Avec `--automatic true` dans les réglages, un mois se clôt de lui-même un jour
après sa fin. Une facture s'écrit en JSON, en CSV, en Markdown, ou en page à imprimer. Elles sont
en anglais.

HOSTRIX ne demande à personne de payer, et ne sait pas ce qui l'a été. Vérifiez que ce que disent
les factures est ce que la loi demande chez vous.

## Mois, prévision et budget

La page **Facturation** du tableau de bord, `hostrix billing bill` et `hostrix billing bills`
montrent ce que paie une organisation, mois par mois, chose par chose, et où va le mois : ce qu'il
donnera si les jours qui restent coûtent ce qu'ont coûté les sept derniers en moyenne, avec le
moins cher et le plus cher d'entre eux de part et d'autre.

```sh
hostrix billing budget acme 50
```

Une organisation dit elle-même ce qu'elle compte dépenser par mois, taxes comprises. Une
[alerte](operations.md#surveillance-et-alertes) dit quand 80 % en sont dépensés, quand il l'est en entier, et
quand le mois va le dépasser : une fois chacune par mois. Rien ne s'arrête. Qui peut voir les
factures de l'organisation la reçoit aussi, comme l'événement `budget_alert`, et la lit à côté du
budget. La prévision ne tient compte que des jours entiers : ni le premier jour d'une organisation,
ni le premier compté ici ne disent rien.

Une facture contient tout ce que consomme une organisation : qui se voit cacher une partie par une
[règle d'accès](operations.md#programmes-jetons-limités-règles-daccès) ne voit pas ses factures,
ni les anciennes qui nomment ce qui lui est caché.

## Si le compte est bon

```sh
hostrix billing check --month 2026-11
```

compare, sans rien changer :

| Quoi | Avec quoi |
| --- | --- |
| Chaque facture | Ce qui est compté maintenant pour ce mois, à ses prix |
| Le processeur de chaque application | Ses heures d'utilisation, mesurées à part : un dixième est admis |
| Le temps compté pour chaque chose | Le temps qu'il y a eu : jamais plus |
| Chaque machine, base, disque et seau en place | Le temps depuis sa création : ce qui n'a pas été vu, pendant un arrêt de ce serveur par exemple, ou ne l'a jamais été |

Les heures d'utilisation sont gardées aussi longtemps que les
[mesures](operations.md#surveillance-et-alertes) : seuls les jours encore connus sont comparés.
