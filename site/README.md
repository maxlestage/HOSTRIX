# HOSTRIX — le site de présentation

Le site de HOSTRIX, **écrit uniquement en Rythme** avec [Facile](https://github.com/maxlestage/Facile)
et publié sur **GitHub Pages** : <https://maxlestage.github.io/HOSTRIX/>.

- trois langues : français (`/`), anglais (`/en`), espagnol (`/es`), avec `hreflang`, sitemap et Open Graph ;
- mobile first, sans aucun défilement horizontal de 320 px à 1440 px (vérifié dans Chromium à chaque push) ;
- des animations partout : CSS (apparitions au défilement, aurores, orbites, marquees, anneaux, dégradés)
  et six **îlots Rythme compilés en WebAssembly** : le terminal de déploiement, les compteurs, le déploiement
  sans interruption, les domaines automatiques, le monitoring, le mode hors ligne ;
- aucune ligne de JavaScript écrite à la main, sauf le service worker (`sw.js`), que le navigateur exige ; `prefers-reduced-motion` respecté ;
- PWA installable et utilisable hors ligne (un manifeste et une page hors ligne par langue, service worker, icônes, captures) ;
- un footer complet : produit, plateforme, autres projets, ressources, légal, langues, installation, statut.

| Fichier | Contenu |
|---|---|
| `app.ry` | les routes (3 langues), le sitemap, robots.txt, la PWA, le bouclier de sécurité |
| `textes_fr.ry`, `textes_en.ry`, `textes_es.ry` | tous les textes, une langue par fichier |
| `accueil.ry` | la page d'accueil, section par section |
| `mise_en_page.ry` | l'en-tête, le menu mobile, le footer, le `<head>` |
| `pages.ry` | mentions légales, confidentialité, hors ligne, 404 |
| `installable.ry`, `sw.js` | le manifeste de chaque langue et le service worker |
| `client/*.ry` | les îlots (Rythme dans le navigateur, en WebAssembly) |
| `public/` | la feuille de style et les icônes |
| `tests/` | les tests Facile (`facile test`) et le test du navigateur |
| `../scripts/export-site.sh` | l'export statique pour GitHub Pages (en Rythme, `../tools/export_site.ry`) |
| `../scripts/serve-pages.mjs` | sert l'export comme GitHub Pages, pour le tester |

```sh
facile dev site      # http://localhost:3000
facile test          # dans site/
```

## Tout depuis un téléphone

1. Modifier un fichier sur github.com ou dans l'application GitHub, sur n'importe quelle branche.
2. Le workflow **CI** vérifie (`facile check`, `rythme fmt --check`, `facile test`, Chromium de 320 à 1280 px),
   exporte le site en fichiers statiques et repasse l'export dans Chromium,
   **fusionne automatiquement la branche dans `master`**, puis **publie `master` sur GitHub Pages**.
3. Une seule fois, dans *Settings → Pages → Build and deployment → Source* : choisir **GitHub Actions**.
4. Republier à la main : *Actions → CI → Run workflow* (branche `master`).
5. Avec un nom de domaine à vous : *Settings → Pages → Custom domain*, puis les variables
   `SITE_URL` (`https://exemple.fr`) et `BASE_PATH` (`/`) dans *Settings → Secrets and variables → Actions → Variables*.

### Pourquoi un export statique

GitHub Pages ne sert que des fichiers. Le workflow lance donc `facile serve`, lit chaque page
en suivant ses liens, enregistre les pages, les îlots (WebAssembly), le manifeste et le service
worker, et place les adresses sous `/HOSTRIX/`. Les animations et les îlots fonctionnent
dans le navigateur : rien ne change pour le visiteur.
