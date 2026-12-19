# HOSTRIX — le site de présentation

Le site de HOSTRIX, **écrit uniquement en Rythme** avec [Facile](https://github.com/maxlestage/Facile)
et déployé sur Heroku par le buildpack [RYFORGE](https://github.com/maxlestage/RYFORGE).

- trois langues : français (`/`), anglais (`/en`), espagnol (`/es`), avec `hreflang`, sitemap et Open Graph ;
- mobile first, sans aucun défilement horizontal de 320 px à 1440 px (vérifié dans Chromium à chaque push) ;
- des animations partout : CSS (apparitions au défilement, aurores, orbites, marquees, anneaux, dégradés)
  et six **îlots Rythme compilés en WebAssembly** : le terminal de déploiement, les compteurs, le déploiement
  sans interruption, les domaines automatiques, le monitoring, le mode hors ligne ;
- aucune ligne de JavaScript écrite à la main ; `prefers-reduced-motion` respecté ;
- PWA installable et utilisable hors ligne (manifeste, service worker, icônes, page hors ligne) ;
- un footer complet : produit, plateforme, écosystème, ressources, légal, langues, statut.

| Fichier | Contenu |
|---|---|
| `app.ry` | les routes (3 langues), le sitemap, robots.txt, la PWA, le bouclier de sécurité |
| `textes_fr.ry`, `textes_en.ry`, `textes_es.ry` | tous les textes, une langue par fichier |
| `accueil.ry` | la page d'accueil, section par section |
| `mise_en_page.ry` | l'en-tête, le menu mobile, le footer, le `<head>` |
| `pages.ry` | mentions légales, confidentialité, hors ligne, 404 |
| `client/*.ry` | les îlots (Rythme dans le navigateur, en WebAssembly) |
| `public/` | la feuille de style et les icônes |
| `tests/` | les tests Facile (`facile test`) et le test du navigateur |

```sh
facile dev site      # http://localhost:3000
facile test          # dans site/
```

## Tout depuis un téléphone

1. Modifier un fichier sur github.com ou dans l'application GitHub, sur n'importe quelle branche.
2. Le workflow **Site** vérifie (`facile check`, `rythme fmt --check`, `facile test`, Chromium de 320 à 1440 px),
   **fusionne automatiquement la branche dans `master`**, puis **déploie sur Heroku** avec RYFORGE.
3. Une seule fois, dans *Settings → Secrets and variables → Actions* :
   - le secret `HEROKU_API_KEY` (Heroku → Account settings → API Key) ;
   - le secret `REPOS_TOKEN`, un jeton GitHub qui peut lire `maxlestage/RYFORGE` tant que ce dépôt est privé ;
   - facultatif : les variables `HEROKU_APP_NAME` (`hostrix` par défaut) et `HEROKU_REGION` (`eu`).
4. Redéployer à la main : *Actions → Site → Run workflow*.
