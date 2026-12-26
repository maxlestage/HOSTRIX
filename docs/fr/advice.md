# Recommandations

HOSTRIX regarde chaque heure ce qui a été mesuré, dépensé et cassé, et dit ce
qui pourrait aller mieux. **Rien n'est appliqué de lui-même** : une personne
approuve ou refuse, depuis la page Recommandations du tableau de bord, avec
`hostrix recommendations` ou par l'API.

Tout est calculé sur le serveur, avec des règles fixes et vos propres mesures ;
rien n'en sort.

## Ce qui est recommandé

| Type | Ce qui le fait dire | Ce que fait une approbation |
| --- | --- | --- |
| `oversized` | Plus de mémoire, de processeur ou d'instances que ce qui a été pris en 7 jours | Un scale, comme à la main |
| `tight` | Une instance est arrivée à neuf dixièmes de sa limite | Un scale |
| `growth` | Au rythme des derniers jours, la limite sera atteinte dans les deux semaines | Un scale |
| `placement` | Toutes les instances au même endroit alors qu'elles pourraient être réparties, ou sur un nœud à vider | Les instances sont placées de nouveau |
| `cost` | Un jour a coûté bien plus que d'habitude | Rien : quelqu'un s'en occupe |
| `recurring` | La même panne plusieurs fois en 7 jours, avec ce que ces fois ont en commun : après une mise en ligne, à la même heure | Rien : quelqu'un s'en occupe |
| `unused` | Une machine ou une base arrêtée, un disque que rien n'utilise, depuis plus de deux semaines | Rien : quelqu'un s'en occupe |
| `capacity` | Ce serveur sera plein dans le mois | Rien : quelqu'un s'en occupe |

Chacune dit pourquoi, les mesures dont elle vient, sa confiance (en pour cent),
ce qu'elle ferait, si cela peut couper quelque chose (`interrupts`), ce que cela
change à ce qui est payé par mois, comment revenir en arrière, et jusqu'à quand
elle peut être approuvée.

Une seule recommandation est faite par sujet : elle est mise à jour quand les
mesures changent, et fermée (`obsolete`) quand elle ne vaut plus. Une nouvelle
est annoncée comme une [alerte](operations.md#surveillance-et-alertes) de niveau
`info`, sans montant.

## Répondre

```sh
hostrix recommendations             # ce qui attend une réponse
hostrix recommendations 12          # une seule, en entier, et comment l'approuver
hostrix recommendations approve 12 --as 'CONDITIONS' --note "vu avec Sam"
hostrix recommendations refuse 12 --note "gardé pour les soldes"
```

**Ce qui est appliqué est ce qui a été lu.** L'approbation renvoie les
`conditions` lues ; HOSTRIX refait le calcul juste avant d'agir. Si elles ont
changé, si la recommandation est trop vieille, ou si quelqu'un a déjà répondu,
il refuse (409) et rien n'est fait. Deux approbations en même temps n'agissent
qu'une fois.

Qui peut répondre :

| De quoi il s'agit | Ce qu'il faut |
| --- | --- |
| Une application | `deploy` sur l'environnement |
| Une machine, une base ou un disque d'une organisation | `manage_apps` sur l'organisation |
| Le serveur | `manage_settings` |

Les voir demande `view_metrics` au même endroit. Chaque réponse est au
[journal d'audit](operations.md#le-journal-daudit). Un refus est gardé 30 jours,
sauf si les conditions changent.

## Ce que cela a donné

Une approbation est suivie : `applying`, puis `done` une fois en place, ou
`failed` si ce n'est pas le cas au bout d'une heure. Elle n'est jamais demandée
une seconde fois d'elle-même.

Après un jour ou plus, HOSTRIX regarde ce que cela a donné : `held` (cela a
tenu), `not_held` (par exemple, l'application a manqué de mémoire depuis) ou
`unknown` (trop peu a été mesuré). Ce qui n'a pas tenu rend la suivante, sur le
même sujet, moins sûre. `hostrix recommendations --all` montre l'historique ; il
est gardé un an.

## Où vont les besoins

`hostrix forecast shop` prend le plus haut de chaque jour, jusqu'à 30 jours, et
en tire une pente : ce qui sera pris dans 30 jours, et le jour où la limite sera
atteinte. La pente est la médiane de toutes les paires de jours : un jour
exceptionnel ne la change pas. Rien n'est dit avant 7 jours de mesures, ni quand
les jours varient plus qu'ils ne montent. C'est un prolongement du passé : une
campagne ou une nouvelle version n'y sont pas.

## Le coût avant de déployer

```sh
hostrix estimate shop --instances 3 --memory-mib 512
```

donne ce que l'environnement coûte par mois et ce qu'il coûterait, de deux
façons : s'il continue de prendre ce qu'il prend, et s'il prend tout ce qu'il
peut, tout le mois. Et s'il y a la place, à côté de ce qui tourne (la commande
sort avec 1 s'il n'y en a pas : une CI peut s'arrêter là).

Seuls le processeur et la mémoire sont comptés, aux
[prix](billing.md#ce-que-cela-coûte) d'aujourd'hui, avant toute formule, remise
ou taxe : ni les échanges avec les visiteurs, ni les disques, ni les
sauvegardes.

## Si un nœud tombait

```sh
hostrix simulate --lose node-2                       # un nœud perdu
hostrix simulate --lose region:eu                    # toute une région
hostrix simulate --add 2x8192/4000 --label region=eu # deux nœuds de plus
hostrix simulate --place 3x2048/500                  # trois instances de plus
```

C'est le vrai placement qui répond, sur les nœuds tels qu'ils sont maintenant :
ce qui continuerait ailleurs, ce qui n'aurait plus de place et pourquoi, ce
qu'il resterait. Aucun nœud n'est touché. La commande sort avec 1 quand quelque
chose n'aurait pas de place. Sans cluster, ce serveur est le seul nœud
(`this-server`). Il faut `manage_settings`.

## Réglages

`[healing] advice = false` arrête la recherche ; `advice_days` dit combien de
jours une recommandation peut être approuvée. Voir la
[configuration](configuration.md#healing).
