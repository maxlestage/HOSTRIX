# HOSTRIX — feuille de route

Les 20 phases du cahier des charges 1.0, puis les 12 phases du cahier des charges 2.0
(phases 21 à 32) et la phase 33, découpées en tâches qu'une séance de travail termine avec leurs tests. Une tâche cochée est fusionnée dans `master` avec une CI verte.

**Comment s'en servir depuis un téléphone :** cocher, décocher, réordonner ou annoter
une ligne directement sur github.com. La tâche suivante est toujours la première case
non cochée, dans l'ordre du fichier. Une ligne qui commence par `⏸` est mise de côté.

**Règles de chaque tâche :** des tests (`cargo test`), aucun avertissement
(`cargo clippy -D warnings`), le format (`cargo fmt`), pas de `unsafe`, pas de `unwrap`
hors des tests, la documentation des fonctions publiques.

**Langues :** le code nouveau est en Rust (la plateforme : `crates/`, `apps/`), en
**Rythme 4** (la version de `.rythme-version` : le site, les outils de `tools/`) ou en
Python. Ce qui existe déjà n'est pas réécrit.

**Critères de fusion (2.0) :** en plus des règles ci-dessus, la documentation (FR, EN, ES)
et `CHANGELOG.md` sont à jour, et une fonction nouvelle a son test d'intégration.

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
- [x] 19.5 Test de bout en bout du parcours complet en conteneur : dépôt Git → build → déploiement → HTTPS → sauvegarde → restauration sur un serveur neuf
- [x] 19.6 Limites des builds en production : cgroups délégués par systemd (processeur, mémoire, processus), quota de disque du dossier de build
- [x] 19.7 Sauvegarde complète et cohérente : configuration et clés comprises (chiffrées par une phrase secrète), manifeste avec empreintes SHA-256, vérification d'intégrité avant toute restauration
- [x] 19.8 Corruption de données : détection au démarrage (base, journal d'audit, volumes), restauration guidée depuis le dernier instantané sain
- [x] 19.9 Déploiement prudent : mémoire, disque et ports vérifiés avant de construire ; refus expliqué plutôt qu'une panne à mi-chemin

### Phase 20 · HOSTRIX 1.0
- [x] 20.1 Documentation complète (FR, EN, ES)
- [x] 20.2 Binaires publiés pour chaque version, notes de version
- [x] 20.3 HOSTRIX héberge son propre site

## Version 2.0 — Plateforme PaaS multi-serveurs

D'après le cahier des charges 2.0 (décembre 2026). Il ne repart pas de zéro : les crates
existantes sont gardées et consolidées, une nouvelle crate n'est créée que si ses
responsabilités le justifient, et le mode mono-nœud reste complet. Toute réparation
destructive demande une validation humaine. Les lignes qui demandent un vrai VPS,
plusieurs machines ou du matériel Apple et Android restent `⏸` jusqu'à ce qu'ils existent ;
tout le reste est écrit derrière une interface et testé avec une version simulée.

**Décision (21 décembre 2026) :** Paquets reste tel qu'il est, le framework web de
HOSTRIX (API, WebSockets). L'installation des runtimes reste dans `hostrix-dependency`,
derrière l'interface `RuntimeProvider` (22.1).

### Phase 21 · Architecture et consolidation
- [x] 21.1 Revue des 48 crates : responsabilités, dépendances, doublons ; `docs/architecture/crates.md` vérifié par un test
- [x] 21.2 Test d'architecture dans la CI : graphe des dépendances acyclique, règles d'appartenance entre couches
- [x] 21.3 `hostrix-contracts` : les contrats inter-domaines sortent de `hostrix-core`, qui garde les types fondamentaux, les erreurs et les identifiants
- [x] 21.4 Control Plane et Data Plane séparés dans `hostrixd` par des interfaces explicites, le mode mono-nœud inchangé
- [x] 21.5 API versionnée : `/api/v2/` à côté de `/v1/` (compatibilité testée), description OpenAPI générée depuis les routes
- [x] 21.6 CI renforcée : tests de documentation, SBOM, recherche de secrets, fuzzing planifié chaque nuit

### Phase 22 · Dépendances et données : PAQUETS, NUAGE, MEMOIRE
- [x] 22.1 Interface d'installation des runtimes : demande structurée (runtime, version, outils, cible, isolation), réponse (version installée, chemin, empreintes, statut, incompatibilités)
- [x] 22.2 Historique des installations, désinstallation propre, mise à jour contrôlée, retour à la version précédente
- [x] 22.3 Signatures des archives quand la source les publie, SBOM des runtimes installés, aucune installation non vérifiée
- [x] 22.4 Hors ligne : caches vérifiés utilisés, installation refusée avec la raison exacte
- [x] 22.5 Adaptateur PAQUETS pour les dépendances : décidé que non, Paquets reste le framework web ; les runtimes passent par `RuntimeProvider` (22.1)
- [x] 22.6 Adaptateurs NUAGE et MEMOIRE dans `hostrix-database` : capacités réelles des versions utilisées vérifiées au démarrage
- [x] 22.7 Migrations versionnées testées, en « extension puis contraction » pour garder le retour arrière possible
- [x] 22.8 Parcours NUAGE : base, écritures, transaction, instantané, arrêt brutal, redémarrage, intégrité, restauration

### Phase 23 · Deployment Intelligence
- [x] 23.1 Détection avancée : variables d'environnement attendues, besoins de stockage, de réseau et de ressources, proposés puis acceptés ou modifiés
- [x] 23.2 Cache de détection et de build par empreinte du dépôt ; builds parallèles bornés
- [x] 23.3 Registre d'artefacts : rétention, empreintes, partage entre nœuds derrière une interface
- [x] 23.4 Environnements par application (development, staging, production, personnalisés) : configuration, secrets, domaines, ressources et déploiements propres
- [x] 23.5 Preview deployments : un environnement par pull request, son URL, sa santé, supprimé à expiration (durée réglable)
- [x] 23.6 Templates prêts à déployer : API Rust, Node.js, Python, Go, PHP, site statique, Rythme

### Phase 24 · Orchestrator et nœuds
- [x] 24.1 `hostrix-agent-protocol` : messages versionnés, numéros de séquence, protection contre le rejeu, versions compatibles ; fuzzé
- [x] 24.2 Canal TLS mutuel Control Plane ↔ nœud : identité unique, certificats révocables, aucun port d'administration public
- [x] 24.3 Nœuds : enregistrement, authentification, capacité, heartbeats, détection des nœuds perdus
- [x] 24.4 Exécutable `hostrix-node` pour les nœuds distants, qui partage l'agent et le runtime sans dupliquer leur logique
- [x] 24.5 Placement : volumes, secrets, ports et contraintes vérifiés avant d'affecter ; drain d'un nœud, réintégration après incident
- [x] 24.6 Un nœud sans Control Plane garde sa dernière configuration validée et ses applications, met ses événements en file et se resynchronise
- [x] 24.7 Tests de cluster simulés : plusieurs nœuds sur une machine, perte et retour d'un nœud
- [x] 24.9 Déployer sur les nœuds : `[placement] nodes = true` dans le `hostrix.toml` ; artefact envoyé et vérifié, instances réparties, lancées, surveillées et mesurées à distance, trafic du proxy porté par le canal TLS, instances replacées quand un nœud est perdu (les conteneurs restent sur la machine de `hostrixd`)
- [ ] 24.8 ⏸ Essai multi-nœuds sur de vraies machines

### Phase 25 · Advanced Runtime
- [x] 25.1 Natif : chaque application dans une unité ou un scope systemd, utilisateur Linux dédié, fichiers restreints, `/tmp` isolé
- [x] 25.2 Docker : mise à jour des images, healthchecks, nettoyage, secrets fournis sans entrer dans l'image
- [x] 25.3 Changement de runtime : compatibilité vérifiée et sauvegarde d'abord, jamais de migration destructive des données
- [x] 25.4 Scaling manuel, vertical et horizontal, avec un minimum et un maximum d'instances
- [x] 25.5 Scaling automatique : seuils, périodes de stabilisation, limites globales ; sur un seul VPS, jamais présenté comme de la haute disponibilité

### Phase 26 · Stratégies de déploiement
- [x] 26.1 Une stratégie par application : standard, sans interruption (l'actuelle), blue-green, canari
- [x] 26.2 Blue-green : environnement préparé, vérifié, bascule atomique, retour possible
- [x] 26.3 Proxy : routage pondéré, par chemin, au moins de connexions, affinité de session en option
- [x] 26.4 Canari : pourcentage initial, durée d'observation, paliers, seuils d'erreurs et de latence, validation ou retour arrière
- [x] 26.5 Migrations des applications : une release qui a fait une migration destructive n'est plus marquée réversible
- [x] 26.6 Proxy : chaque configuration validée (syntaxe, certificats, destinations), activée atomiquement, la précédente remise en cas d'échec

### Phase 27 · Self-Healing
- [x] 27.1 Détection unifiée : processus, HTTP, TCP, mémoire, processeur, disque, proxy, certificat, sauvegarde, corruption, nœud perdu
- [x] 27.2 Politiques : gravité, confiance du diagnostic, risque de perte, tentatives, délais, permissions ; validation humaine pour toute action destructive
- [x] 27.3 Actions : redémarrage, quarantaine d'une boucle de crash, retour arrière, renouvellement, nettoyage autorisé, dernière configuration proxy validée
- [x] 27.4 Historique des incidents : nœud, application, métriques, journaux, diagnostic, actions, résultat, durée de récupération
- [x] 27.5 Parcours de récupération : incident simulé, détection, diagnostic, action autorisée, récupération, vérification

### Phase 28 · Security 2.0
- [x] 28.1 MFA TOTP, codes de secours, révocation des sessions et des appareils
- [x] 28.2 RBAC complet : rôles Operator, Security et Billing en plus ; permissions par organisation, projet, application, environnement, ressource et action
- [x] 28.3 Organisations : membres, invitations, projets, quotas
- [x] 28.4 Secrets : historique, révocation, injection au seul moment nécessaire ; jamais dans les images, journaux, dumps ni manifestes
- [x] 28.5 Journal d'audit chaîné par empreintes et sauvegardé à part, pour chaque action sensible
- [x] 28.6 Réseau : communications entre applications restreintes, règles nftables appliquées atomiquement avec retour arrière
- [x] 28.7 OAuth2 / OIDC en option (`[oidc]`) : se connecter avec Google, GitLab, Keycloak, Entra… (code d'autorisation, PKCE, jetons vérifiés) ; le compte doit exister, son second facteur reste demandé ; bouton dans le tableau de bord

### Phase 29 · Observability 2.0
- [x] 29.1 Métriques applicatives par le proxy : requêtes par seconde, temps de réponse, taux d'erreur, disponibilité, connexions
- [x] 29.2 Ressources par application dans le temps : processeur, mémoire, disque, trafic
- [x] 29.3 Resource Intelligence : surallocation détectée, configuration proposée, économie estimée, appliquée seulement après validation
- [x] 29.4 Traçage distribué : identifiants de trace transmis par le proxy, corrélés aux journaux, export OpenTelemetry
- [x] 29.5 Alertes sur une durée (processeur à 90 % pendant 5 minutes…), nœud indisponible ; rapports exportables
- [x] 29.6 `hostrix doctor` : configuration, permissions, ports, systemd, Docker, stockage, base, certificats, sauvegardes, agents, versions ; rapport sans secret

### Phase 30 · Mobile, CLI et SDK
- [x] 30.1 `hostrix-sdk` : client Rust de l'API (authentification, applications, déploiements, journaux, monitoring, domaines, sauvegardes, nœuds)
- [x] 30.2 `hostrix-cli` : login, apps, deploy, rollback, logs, status, doctor… ; sortie JSON, codes de retour, autocomplétion, plusieurs serveurs
- [x] 30.3 API temps réel (WebSocket ou SSE) : builds, déploiements, journaux, métriques, alertes, cluster
- [x] 30.4 Dashboard : pages Nodes, Alerts, Runtimes et NUAGE, recherche globale, favoris, actions groupées, mode clair, FR/EN/ES, installable (PWA)
- [x] 30.5 `hostrix-mobile-core` : modèles, authentification et état partagés, en Rust
- [ ] 30.6 ⏸ Clients iOS et iPadOS (signature et distribution Apple)
- [ ] 30.7 ⏸ Clients Android, smartphones et tablettes
- [ ] 30.8 ⏸ Notifications push (APNs, FCM), sans secret dans les messages

### Phase 31 · Disaster Recovery et haute disponibilité
- [x] 31.1 Politique de sauvegarde par application : fréquence, rétentions courte et longue, plusieurs destinations
- [x] 31.2 Restauration sélective (une application, un volume) en plus de la complète
- [x] 31.3 Restauration de contrôle périodique dans un espace isolé, sans toucher la production
- [x] 31.4 RPO et RTO réglables, mesurés et rapportés
- [x] 31.5 Mise à jour coordonnée : signatures vérifiées, sauvegarde d'abord, nœuds un par un puis Control Plane, versions incompatibles bloquées
- [ ] 31.6 ⏸ Réplication des données et redondance du Control Plane, selon les capacités réelles de NUAGE

### Phase 32 · HOSTRIX 2.0 en production
- [x] 32.1 Plugins : adaptateurs Rust intégrés, plugins externes isolés derrière un protocole contrôlé (permissions déclarées, signature, révocation, audit)
- [x] 32.2 Tests de charge progressifs : 100 puis 1 000 applications, builds et déploiements simultanés, journaux et métriques intensifs
- [x] 32.3 Binaires Linux ARM64 : construits et testés sur une machine ARM64, une seule signature pour les deux architectures, un nœud d'une autre architecture refusé
- [x] 32.4 Documentation 2.0 (FR, EN, ES) : architecture, multi-serveurs, CLI, SDK, plugins, migration de version
- [x] 32.5 Audit final ; les conditions de publication d'une version vérifiées par la CI
- [ ] 32.6 ⏸ Tests sur un VPS OVH (avec 18.4) et sur plusieurs nœuds réels
- [ ] 32.7 ⏸ Les cinq démonstrations : GitHub → HTTPS sans intervention ; nouvelle version sans interruption ; perte d'un nœud ; serveur neuf depuis une sauvegarde ; tout depuis un téléphone

### Phase 33 · Liberté : n'importe quel VPS, les variables dans HOSTRIX
- [x] 33.1 Variables d'une application écrites dans HOSTRIX : API, `hostrix env`, un `.env` entier, secrets reconnus, appliquées aussitôt si on le demande
- [x] 33.2 Onglet « Variables » du tableau de bord, par environnement, utilisable au téléphone (FR, EN, ES)
- [x] 33.3 Programmes qui démarrent dès glibc 2.28 (2018), sur x86_64 et ARM64
- [x] 33.4 Installateur pour tout Linux avec systemd : essayé par la CI sur douze systèmes (Debian, Ubuntu, AlmaLinux, Fedora, Amazon Linux, openSUSE, Arch Linux)
- [x] 33.5 Changer de VPS : le serveur entier dans un dossier scellé (`--move-out`, `HOSTRIX_MOVE_IN`)
- [x] 33.6 Tableau de bord, API et webhooks GitHub publiés par HOSTRIX lui-même à un nom à lui, en HTTPS (`api.public_url`, `HOSTRIX_DOMAIN`) : plus besoin de tunnel, un téléphone suffit
- [x] 33.7 La commande `hostrix` installée et mise à jour avec le serveur ; un déménagement emporte aussi `hostrix.env` et la clé de la GitHub App
- [x] 33.8 Essai sur de vrais systèmes en machines virtuelles (images des hébergeurs, pare-feu actif, SELinux, AppArmor) : installer, déployer, redémarrer la machine, déménager
- [x] 33.9 Journaux des applications isolées (`native_isolation = "systemd"`) écrits dans un dossier de l'agent, que hostrixd peut lire mais pas remplacer
