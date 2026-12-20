# HOSTRIX — feuille de route

Les 20 phases du cahier des charges (et une phase d'idées pour après 1.0), découpées en tâches qu'une séance de travail
termine avec leurs tests. Une tâche cochée est fusionnée dans `master` avec une CI verte.

**Comment s'en servir depuis un téléphone :** cocher, décocher, réordonner ou annoter
une ligne directement sur github.com. La tâche suivante est toujours la première case
non cochée, dans l'ordre du fichier. Une ligne qui commence par `⏸` est mise de côté.

**Règles de chaque tâche :** des tests (`cargo test`), aucun avertissement
(`cargo clippy -D warnings`), le format (`cargo fmt`), pas de `unsafe`, pas de `unwrap`
hors des tests, la documentation des fonctions publiques.

**Principe :** un premier déploiement complet tôt (0.5), puis chaque couche s'approfondit.
Tant qu'aucun VPS n'est branché, tout ce qui touche le système (systemd, pare-feu,
Docker, ports 80/443) est écrit derrière une interface et testé avec une version simulée.

---

## Version 0.1 — Fondations, Core, nuage et paquets

### Phase 1 · Fondations Rust et workspace
- [x] 1.1 Workspace à jour : Rust stable le plus récent, édition 2024, `rust-version`, dépendances communes aux dernières versions
- [x] 1.2 CI Rust : `fmt`, `clippy -D warnings`, tests, binaire Linux ; fusion automatique sur `master` quand le site **et** le Rust sont verts
- [x] 1.3 `hostrix-core` : erreurs typées (`HostrixError` avec contexte), identifiants (`AppId`, `DeploymentId`, `BuildId`… en UUID v7), horloge injectable
- [x] 1.4 `hostrix-core` : interfaces des couches (traits `Detector`, `Builder`, `Runtime`, `Proxy`, `Store`…) pour que les modules se parlent sans dépendre les uns des autres
- [x] 1.5 `hostrix-config` : configuration TOML + variables d'environnement, valeurs par défaut, validation avec messages clairs, `hostrix.toml` d'exemple
- [x] 1.6 `hostrix-events` : bus d'événements asynchrone typé (publication, abonnements, historique borné)
- [x] 1.7 `hostrix-tasks` : file de tâches avec priorités, annulation, délai maximal, reprise après redémarrage
- [x] 1.8 `hostrix-scheduler` : tâches périodiques (expressions cron), sans double exécution
- [x] 1.9 `hostrixd` : démarrage, journal structuré (`tracing`), arrêt propre sur SIGTERM, `--check-config`
- [x] 1.10 `hostrix-testkit` : système de fichiers temporaire, horloge simulée, faux dépôts Git, faux runtime

### Phase 2 · HOSTRIX Core et intégration nuage
- [x] 2.1 `hostrix-database` : nuage embarqué (Memoire), ouverture, chiffrement au repos, chemins de données
- [x] 2.2 Modèles : applications, environnements, déploiements, builds, releases, domaines, utilisateurs
- [x] 2.3 Migrations versionnées et testées (montée sur base vide et sur base existante)
- [x] 2.4 Dépôts de données (`AppStore`, `DeploymentStore`…) derrière les traits du Core
- [x] 2.5 Journal d'audit : qui a fait quoi, quand, non modifiable
- [x] 2.6 Sauvegarde et restauration de la base au démarrage (snapshots nuage)

### Phase 3 · API paquets et authentification
- [x] 3.1 `hostrix-api` : serveur paquets, `/health`, `/v1/info`, erreurs JSON uniformes, versionnage
- [x] 3.2 `hostrix-auth` : comptes, mots de passe Argon2id, sessions, jetons d'API révocables
- [x] 3.3 Double authentification TOTP et codes de secours
- [x] 3.4 `hostrix-permissions` : rôles (Owner, Admin, Developer, Viewer) et contrôle sur chaque route
- [x] 3.5 Limitation de débit, protection contre la force brute, en-têtes de sécurité
- [x] 3.6 API applications : créer, lister, modifier, supprimer
- [x] 3.7 WebSocket d'événements en direct (déploiements, logs)
- [x] 3.8 Documentation OpenAPI générée et testée

## Version 0.2 — GitHub et dépôts

### Phase 4 · Intégration GitHub
- [x] 4.1 `hostrix-github` : GitHub App (JWT, jetons d'installation), cache des jetons
- [x] 4.2 `hostrix-webhooks` : réception, vérification de signature HMAC, anti-rejeu
- [x] 4.3 Événements `push`, `pull_request`, `release` → événements HOSTRIX
- [x] 4.4 Statuts de commit et checks GitHub pendant un déploiement
- [x] 4.5 Liste des dépôts accessibles et branchement d'un dépôt à une application

### Phase 5 · Repository Manager
- [x] 5.1 `hostrix-git` : clone et fetch (gix, Rust pur), commit précis, profondeur réglable
- [x] 5.2 `hostrix-repository` : cache des dépôts, nettoyage, verrou par dépôt
- [x] 5.3 Sous-modules, LFS facultatif, dépôts privés via la GitHub App
- [x] 5.4 Lecture de `hostrix.toml` dans le dépôt (manifeste de l'application)

## Version 0.3 — Détection et dépendances

### Phase 6 · Project Detector
- [x] 6.1 `hostrix-detector` : Rust (Cargo.toml, workspaces, binaire à lancer)
- [x] 6.2 Node.js (npm, pnpm, yarn, bun ; Next, Nuxt, Astro, Express…)
- [x] 6.3 Python (pip, Poetry, uv ; Django, FastAPI, Flask)
- [x] 6.4 Go, PHP (Composer, Laravel), Ruby (Bundler, Rails), Java (Maven, Gradle), .NET
- [x] 6.5 Sites statiques, Rythme et Facile, Dockerfile
- [x] 6.6 Score de confiance, monorepos, explication lisible du choix
- [x] 6.7 `hostrix-manifest` : manifeste final (commande de build, de lancement, port, santé)

### Phase 7 · Dependency Manager hybride
- [x] 7.1 `hostrix-dependency` : versions des runtimes demandées par le projet (fichiers `.nvmrc`, `rust-toolchain.toml`…)
- [x] 7.2 Installation des runtimes par version, sommes de contrôle vérifiées
- [x] 7.3 Cache partagé des dépendances (cargo, npm, pip…) par empreinte des fichiers de verrouillage
- [x] 7.4 Choix natif ou conteneur selon ce qui est disponible sur le VPS

## Version 0.4 — Build Engine et isolation

### Phase 8 · Build Engine et Build Isolation
- [x] 8.1 `hostrix-build` : pipeline de build en étapes, journal en direct, durée de chaque étape
- [x] 8.2 `hostrix-buildpacks` : un buildpack par langage détecté
- [x] 8.3 `hostrix-build-isolation` : utilisateur dédié, répertoire jetable, limites CPU, mémoire et durée (cgroups v2)
- [x] 8.4 Builds en file, nombre maximal en parallèle, annulation
- [x] 8.5 `hostrix-artifacts` : artefacts versionnés, empreinte SHA-256, nettoyage
- [x] 8.6 Cache de build incrémental

## Version 0.5 — Native Runtime (premier déploiement complet)

### Phase 9 · Native Runtime
- [x] 9.1 `hostrix-runtime` : interface commune de lancement, arrêt, état
- [x] 9.2 `hostrix-native` : lancement d'un binaire ou d'une commande avec ses variables
- [x] 9.3 `hostrix-process` : groupes de processus, signaux, ports attribués automatiquement
- [x] 9.4 Unités systemd générées (simulées dans les tests)
- [x] 9.5 **Parcours complet** : webhook → clone → détection → build → lancement → URL locale, testé de bout en bout

## Version 0.6 — Docker Runtime

### Phase 10 · Container Runtime
- [x] 10.1 `hostrix-container` : API Docker par socket (sans CLI), images, conteneurs, réseaux
- [x] 10.2 Build d'images depuis un Dockerfile ou généré
- [x] 10.3 Limites de ressources, volumes, utilisateur non root

### Phase 11 · Hybrid Execution Selector
- [x] 11.1 Choix natif ou conteneur par application, explicable et surchargeable
- [x] 11.2 Bascule d'un mode à l'autre sans perdre la configuration

## Version 0.7 — Déploiement automatique

### Phase 12 · Deployment Engine et Releases
- [x] 12.1 `hostrix-deploy` : le workflow de déploiement en 19 étapes, chaque étape observable
- [x] 12.2 `hostrix-release` : releases numérotées, configuration figée par release
- [x] 12.3 Déploiement sans interruption : la nouvelle instance démarre, passe la santé, puis remplace l'ancienne
- [x] 12.4 `hostrix-health` : contrôles HTTP, TCP et commande, délais et seuils
- [x] 12.5 `hostrix-rollback` : retour à une release précédente en une action
- [x] 12.6 `hostrix-secrets` : secrets chiffrés (enveloppe), rotation, masquage dans les journaux

### Phase 13 · Supervisor et Recovery Engine
- [x] 13.1 `hostrix-supervisor` : redémarrage avec délai croissant, détection des boucles de crash
- [x] 13.2 `hostrix-recovery` : reprise de l'état complet au redémarrage du VPS
- [x] 13.3 Retour automatique à la dernière release saine

## Version 0.8 — Proxy, domaines et HTTPS

### Phase 14 · Reverse Proxy, domaines et SSL
- [x] 14.1 `hostrix-proxy` : reverse proxy HTTP/1.1 et HTTP/2 (hyper), routage par domaine
- [x] 14.2 WebSockets, en-têtes `X-Forwarded-*`, compression, limites
- [x] 14.3 `hostrix-ssl` : certificats Let's Encrypt (ACME, rustls), renouvellement automatique
- [x] 14.4 `hostrix-domains` : domaines personnalisés, vérification DNS, sous-domaines automatiques
- [x] 14.5 `hostrix-network` : ports, réseau interne des applications
- [x] 14.6 `hostrix-proxy-ha` : rechargement à chaud de la configuration sans couper les connexions

## Version 0.9 — Dashboard, monitoring et sauvegardes

### Phase 15 · Storage, Snapshots et Backups
- [x] 15.1 `hostrix-storage` : volumes persistants par application, quotas
- [x] 15.2 `hostrix-snapshot` : snapshots cohérents (applications et base)
- [x] 15.3 `hostrix-backup` : sauvegardes planifiées, rétention, chiffrement, Cloudflare R2 facultatif
- [x] 15.4 Restauration complète testée automatiquement

### Phase 16 · Monitoring, Logs et Alertes
- [x] 16.1 `hostrix-logs` : collecte, rotation, recherche, flux en direct
- [x] 16.2 `hostrix-metrics` : CPU, RAM, disque, réseau par application et pour le VPS
- [x] 16.3 `hostrix-monitor` : état des applications, des certificats, des sauvegardes
- [x] 16.4 `hostrix-alerts` : règles d'alerte, notifications (e-mail, webhook)

### Phase 17 · Dashboard web Egui
- [x] 17.1 `hostrix-dashboard` : application Egui compilée en WebAssembly, servie par `hostrixd`
- [x] 17.2 Connexion, vue d'ensemble, applications, déploiements en direct
- [x] 17.3 Logs, monitoring, domaines, SSL, secrets, sauvegardes, utilisateurs
- [x] 17.4 Mobile first : utilisable sur téléphone

## Version 1.0 — Production autonome et sécurisée

### Phase 18 · Installation VPS et Firewall
- [x] 18.1 Script d'installation en une commande (Debian 13, Ubuntu 26.04 LTS)
- [x] 18.2 `hostrix-firewall` : nftables, ports 22/80/443, protection SSH
- [x] 18.3 `hostrix-agent` : mise à jour de HOSTRIX lui-même, sans interruption
- [ ] 18.4 ⏸ Test sur un vrai VPS OVHcloud (quand le VPS sera pris)

### Phase 19 · Sécurité avancée et tests de production
- [x] 19.1 Audit des dépendances (`cargo audit`, `cargo deny`) dans la CI
- [x] 19.2 Tests de charge, tests de pannes (coupure, disque plein, crash)
- [x] 19.3 Fuzzing des entrées (webhooks, manifeste, API)
- [x] 19.4 Isolation des builds renforcée : espaces de noms Linux, seccomp, réseau coupé, système de fichiers en lecture seule
- [ ] 19.5 Test de bout en bout du parcours complet en conteneur : dépôt Git → build → déploiement → HTTPS → sauvegarde → restauration sur un serveur neuf
- [ ] 19.6 Limites des builds en production : cgroups délégués par systemd (processeur, mémoire, processus), quota de disque du dossier de build
- [ ] 19.7 Sauvegarde complète et cohérente : configuration et clés comprises (chiffrées par une phrase secrète), manifeste avec empreintes SHA-256, vérification d'intégrité avant toute restauration
- [ ] 19.8 Corruption de données : détection au démarrage (base, journal d'audit, volumes), restauration guidée depuis le dernier instantané sain
- [ ] 19.9 Déploiement prudent : mémoire, disque et ports vérifiés avant de construire ; refus expliqué plutôt qu'une panne à mi-chemin

### Phase 20 · HOSTRIX 1.0
- [x] 20.1 Documentation complète (FR, EN, ES)
- [ ] 20.2 Binaires publiés pour chaque version, notes de version
- [ ] 20.3 HOSTRIX héberge son propre site

## Après 1.0 — idées mises de côté

Le parcours complet d'une application (dépôt GitHub → HTTPS, sauvegarde et
restauration fiables) passe avant toute nouvelle fonction : ces lignes attendent 1.0.

### Phase 21 · Au-delà de 1.0
- [ ] 21.1 ⏸ Répartition du trafic : déploiement progressif (canari), poids par version
- [ ] 21.2 ⏸ Analyse des ressources par application : processeur, mémoire, disque, trafic, dans le temps
- [ ] 21.3 ⏸ `hostrix-sdk` : client Rust de l'API (aujourd'hui une coquille vide)
