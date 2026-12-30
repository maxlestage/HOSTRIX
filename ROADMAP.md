# HOSTRIX — feuille de route

Les 20 phases du cahier des charges 1.0, puis les 12 phases du cahier des charges 2.0
(phases 21 à 32), la phase 33 et les phases 34 à 48
(HOSTRIX Ultimate Cloud), découpées en tâches qu'une séance de travail termine avec leurs tests. Une tâche cochée est fusionnée dans `master` avec une CI verte.

**Comment s'en servir depuis un téléphone :** cocher, décocher, réordonner ou annoter
une ligne directement sur github.com. La tâche suivante est toujours la première case
non cochée, dans l'ordre du fichier. Une ligne qui commence par `⏸` est mise de côté.

**Règles de chaque tâche :** des tests (`cargo test`), aucun avertissement
(`cargo clippy -D warnings`), le format (`cargo fmt`), pas de `unsafe`, pas de `unwrap`
hors des tests, la documentation des fonctions publiques.

**Langues :** le code nouveau est en **Rust**, en **Rythme 4** (la version de
`.rythme-version`), en **Go**, en **Python** ou en **Shell**, pour la plateforme comme pour
ses outils.
Chaque partie nouvelle prend celui qui la termine le plus vite et le plus justement ;
Rythme 4 sert à la plateforme comme au site. Ce qui existe déjà n'est pas réécrit.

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
- [ ] 24.8 ⏸ Essai multi-nœuds sur de vraies machines ; en machines virtuelles, à chaque envoi : fait (32.8)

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
- [ ] 30.8 ⏸ Notifications push des clients natifs (APNs, FCM), sans secret dans les messages : sans compte, celles du tableau de bord sont faites (47.6)

### Phase 31 · Disaster Recovery et haute disponibilité
- [x] 31.1 Politique de sauvegarde par application : fréquence, rétentions courte et longue, plusieurs destinations
- [x] 31.2 Restauration sélective (une application, un volume) en plus de la complète
- [x] 31.3 Restauration de contrôle périodique dans un espace isolé, sans toucher la production
- [x] 31.4 RPO et RTO réglables, mesurés et rapportés
- [x] 31.5 Mise à jour coordonnée : signatures vérifiées, sauvegarde d'abord, nœuds un par un puis Control Plane, versions incompatibles bloquées
- [x] 31.6 Réplication des données et redondance du Control Plane, selon les capacités réelles de NUAGE : faite par la phase 36 (état administratif, secrets, clés et builds sur trois serveurs) ; les volumes restent où ils sont et se retrouvent par les sauvegardes

### Phase 32 · HOSTRIX 2.0 en production
- [x] 32.1 Plugins : adaptateurs Rust intégrés, plugins externes isolés derrière un protocole contrôlé (permissions déclarées, signature, révocation, audit)
- [x] 32.2 Tests de charge progressifs : 100 puis 1 000 applications, builds et déploiements simultanés, journaux et métriques intensifs
- [x] 32.3 Binaires Linux ARM64 : construits et testés sur une machine ARM64, une seule signature pour les deux architectures, un nœud d'une autre architecture refusé
- [x] 32.4 Documentation 2.0 (FR, EN, ES) : architecture, multi-serveurs, CLI, SDK, plugins, migration de version
- [x] 32.5 Audit final ; les conditions de publication d'une version vérifiées par la CI
- [ ] 32.6 ⏸ Tests sur un VPS OVH (avec 18.4) et sur plusieurs nœuds réels ; en machines virtuelles : fait (32.8)
- [x] 32.7 Les cinq démonstrations : GitHub → HTTPS sans intervention ; nouvelle version sans interruption ; perte d'un nœud ; serveur neuf depuis une sauvegarde ; tout depuis un téléphone. Mesurées à chaque envoi, sur des machines virtuelles et un téléphone simulé (`scripts/demonstrate.py`) ; sur de vrais serveurs avec 32.6
- [x] 32.8 Trois serveurs HOSTRIX et deux nœuds, en machines virtuelles, à chaque envoi : celui qui mène est perdu, revient, puis passe la main ; mesuré pour un visiteur qui n'arrête jamais (`scripts/demonstrate-servers.py`)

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
- [x] 33.10 GitHub relié depuis le tableau de bord : l'App créée en quelques touches, sans fichier à modifier ni redémarrage
- [x] 33.11 Une application créée depuis le tableau de bord : choisir le dépôt, le nom, premier déploiement suivi en direct
- [x] 33.12 Version 0.2.0 prête : son numéro, ses notes, ses archives x86_64 et ARM64 construites et essayées par la CI
- [x] 33.13 Publication de la 0.2.0, le 27 décembre 2026 : signée avec la clé que l'installateur donne aux serveurs (secret `RELEASE_KEY`), avec l'accord de l'auteur (`PUBLISH_RELEASES`)

## Version 2.1 — Fondations Cloud

HOSTRIX Ultimate Cloud (décembre 2026) : un cloud indépendant et modulaire, du simple VPS à
plusieurs régions. Les phases 1 à 33 et leurs crates restent ; rien n'est réécrit, une crate ne
s'ajoute que si aucune ne porte déjà sa responsabilité. HOSTRIX, PAQUETS, NUAGE et MEMOIRE restent
des produits indépendants. La perte du contrôle global n'arrête jamais une application déployée.

Chaque tâche est validée à trois niveaux : simulateurs déterministes (les contrats des vrais
adaptateurs), machines virtuelles, puis serveurs réels. ⏸ : attend du matériel, un compte ou un tiers.

### Phase 34 · Ultimate Cloud Architecture
Objectif : préparer le passage du PaaS multi-serveurs à une plateforme cloud complète.

- [x] 34.1 Architecture globale documentée (FR, EN, ES)
- [x] 34.2 Les six plans définis : Global Control, Regional Control, Security, Compute, Data, Network & Edge
- [x] 34.3 Modèle unifié des ressources cloud : UUID v7, organisation propriétaire, état, version, métadonnées d'audit
- [x] 34.4 Régions et zones de disponibilité
- [x] 34.5 Contrats inter-domaines versionnés, opérations idempotentes, conflits explicites
- [x] 34.6 Capacités et quotas
- [x] 34.7 Tests automatiques des dépendances architecturales : chaque crate a son plan
- [x] 34.8 Compatibilité avec le mode mono-VPS existant

### Phase 35 · Multi-Region Orchestrator
Objectif : gérer plusieurs infrastructures géographiques.

- [x] 35.1 Gestion de plusieurs régions
- [x] 35.2 Enregistrement des clusters régionaux
- [x] 35.3 Inventaire des machines et des capacités
- [x] 35.4 Placement géographique des applications
- [x] 35.5 Contraintes de résidence des données
- [x] 35.6 Communication inter-régions sécurisée
- [x] 35.7 Détection de la perte d'une région
- [x] 35.8 Répartition des applications selon les politiques
- [x] 35.9 Mode déconnecté et resynchronisation

### Phase 36 · Global Control Plane HA
Objectif : la perte du serveur principal n'arrête ni les applications ni l'administration. Terminée
seulement après démonstration de la cohérence des données et de la reprise après panne ; 36.10 d'abord.
36.10 l'a montré : sur un serveur, NUAGE est sérialisable et durable, mais il ne distingue pas deux copies
d'une même base. L'élection (36.2) et la mise à l'écart de l'ancien leader (36.7) passent donc avant la
réplication (36.4).

- [x] 36.1 Control Plane redondant
- [x] 36.2 Élection d'un leader
- [x] 36.3 Coordination des contrôleurs
- [x] 36.4 Réplication de l'état administratif
- [x] 36.5 Gestion des conflits
- [x] 36.6 Bascule automatique
- [x] 36.7 Prévention du split-brain
- [x] 36.8 Reprise après la perte du serveur principal
- [x] 36.9 Tests de partition réseau
- [x] 36.10 Vérification des garanties de cohérence de NUAGE

## Version 3.0 — IaaS et infrastructure cloud

### Phase 37 · Compute Cloud
Objectif : aller au-delà des applications hébergées, sans écrire d'hyperviseur.

- [x] 37.1 Service de création d'instances
- [x] 37.2 Catalogue d'images Linux
- [x] 37.3 Gestion du CPU, de la RAM et du disque
- [x] 37.4 Cycle de vie des instances
- [x] 37.5 Adaptateurs de VPS et d'hyperviseurs
- [x] 37.6 Backend KVM/QEMU
- [x] 37.7 Backend microVM facultatif
- [x] 37.8 Console distante sécurisée
- [x] 37.9 Snapshots de machines
- [x] 37.10 Migration des instances compatibles
- [x] 37.11 Quotas par organisation
- [x] 37.12 Mesure des ressources consommées

### Phase 38 · Storage Cloud
Objectif : un véritable stockage cloud.

- [x] 38.1 Object Storage
- [x] 38.2 API compatible S3
- [x] 38.3 Buckets et permissions
- [x] 38.4 Versionnage des objets
- [x] 38.5 Block Storage
- [x] 38.6 Volumes attachables
- [x] 38.7 Snapshots incrémentaux
- [x] 38.8 Réplication entre nœuds
- [x] 38.9 Chiffrement et gestion des clés
- [x] 38.10 Quotas et rétention
- [x] 38.11 Vérification de l'intégrité
- [x] 38.12 Restauration automatisée et vérifiée

### Phase 39 · Database Cloud
Objectif : des bases de données managées, par des adaptateurs Rust autour des moteurs existants.

- [x] 39.1 Catalogue de moteurs
- [x] 39.2 PostgreSQL
- [x] 39.3 MariaDB et MySQL
- [x] 39.4 Redis
- [x] 39.5 Isolation par organisation
- [x] 39.6 Réseau privé et authentification ; l'application reçoit son adresse comme secret
- [x] 39.7 Sauvegardes et restaurations, à un instant précis
- [x] 39.8 Réplication
- [x] 39.9 Haute disponibilité
- [x] 39.10 Mise à jour contrôlée
- [x] 39.11 Monitoring des bases
- [x] 39.12 Migration entre serveurs

## Version 3.1 — Cloud Services

### Phase 40 · Network Cloud
Objectif : un réseau cloud programmable.

- [x] 40.1 VPC (`hostrix networks create office 10.1.0.0/16` : une seconde carte dans chaque machine, dont HOSTRIX porte les paquets lui-même, sans privilège ni règle dans le noyau ; essayé avec de vraies machines, voir 40.12)
- [x] 40.2 Sous-réseaux (`networks subnet` ; aucun ne chevauche un autre, aucun ne part tant qu'une machine y est)
- [x] 40.3 Gestion des adresses (IPAM) (la première libre ou celle demandée, gardée par la machine ; deux demandes à la fois ne donnent jamais la même, éprouvé)
- [x] 40.4 IP publiques et privées (`networks open` : un port, ou une adresse de plus du serveur, mène à une machine, en TCP et en UDP, là où `[compute] entrances` le permet ; `--from` dit qui peut entrer)
- [x] 40.5 Security Groups (`networks allow`, `revoke`, et `check` qui dit ce qui refuse ; les réponses passent, une règle retirée arrête ce qui est en cours)
- [x] 40.6 Routage (`networks route` : vers d'autres adresses, par une machine du réseau)
- [x] 40.7 Load Balancer managé (une entrée mène à un groupe : à la machine qui répond et a le moins de connexions ; celle qui tombe est laissée de côté, sans que le visiteur le voie)
- [x] 40.8 DNS managé (`networks name` : `api.internal` pour une machine, un groupe ou une adresse, et des noms entiers, pour le réseau ; chaque machine a déjà le sien)
- [x] 40.9 VPN (`networks device` : un téléphone ou un ordinateur entre par WireGuard, avec un code à scanner ; sa clé est montrée une fois et gardée nulle part, les règles valent pour lui)
- [x] 40.10 Réseau inter-régions (`networks link` : les réseaux de deux serveurs se relient par WireGuard, chacun garde ses règles et continue seul ; jamais essayé encore entre deux serveurs éloignés)
- [x] 40.11 Isolation entre organisations (deux réseaux ne se rencontrent jamais, même avec les mêmes adresses ; une machine ne prend ni l'adresse, ni la carte, ni le nom d'une autre)
- [x] 40.12 Tests de connectivité et de segmentation (chaque machine simulée a une vraie pile TCP/IP au bout de sa carte ; et de vraies machines Debian 13, Ubuntu 24.04 et AlmaLinux 10, avec leur adresse, leurs noms, leurs règles et un redémarrage)

### Phase 41 · Serverless et workflows
Objectif : exécuter du code sans gérer de serveur.

- [x] 41.1 Runtime de fonctions Rust (`hostrixd --template rust-function` en écrit une, déployée comme une autre application ; le modèle est compilé et appelé pour de vrai à chaque essai)
- [x] 41.2 Runtime WebAssembly (un composant `wasi:http/proxy`, hébergé par `hostrixd function` avec wasmtime, sans conteneur ni serveur à elle)
- [x] 41.3 Déclencheurs HTTP (une fonction a ses domaines et son certificat, comme toute application)
- [x] 41.4 Déclencheurs événementiels (`[[triggers]] event` : ceux des applications du projet (`order.paid`) et ceux de HOSTRIX ; `schedule` : à une heure, en UTC)
- [x] 41.5 Scale-to-zero (`[run] sleep_after_secs` : les instances s'arrêtent quand personne ne s'en sert, la requête suivante les démarre et les attend, sans déploiement ni alerte ; éprouvé avec le vrai proxy et dix visiteurs à la fois)
- [x] 41.6 Files de messages (`[queues]`, `hostrix call --queue` : gardées dans la base, une clé évite les doubles)
- [x] 41.7 Exécution asynchrone (`hostrix call shop /report --delay 3600` : un appel que l'on n'attend pas)
- [x] 41.8 Workflows déclaratifs (`[[workflows.<nom>.steps]]` : les étapes reçoivent les résultats d'avant ; une exécution garde les étapes avec lesquelles elle a commencé)
- [x] 41.9 Tentatives et délais (`attempts`, `timeout_secs`, `backoff_secs` : de plus en plus tard, au moins une fois, même si le serveur s'arrête au milieu)
- [x] 41.10 Isolation des fonctions (une instance par requête, ni fichier ni processus, aucun réseau hors des hôtes écrits dans `outbound`)
- [x] 41.11 Limites de ressources (mémoire et temps par requête, requêtes à la fois par instance, messages à la fois par file)
- [x] 41.12 Historique des exécutions (`hostrix executions`, l'onglet *Exécutions* et l'API : envoyé, répondu, essais ; relancer, arrêter ; 14 jours)

### Phase 42 · Cloud Marketplace
Objectif : un catalogue de services et de modèles.

- [x] 42.1 Catalogue des services (dix livrés avec HOSTRIX, chacun essayé pour de vrai avec Docker : `hostrix services catalog`, la page *Services*, l'API)
- [x] 42.2 Templates d'infrastructure (quatre : `watch`, `team`, `site`, `web-app` ; toutes les parties sont créées, ou aucune)
- [x] 42.3 Installation en un clic (réglages, secrets, volumes, base et adresse compris ; un mot de passe fabriqué est dit une fois)
- [x] 42.4 Applications communautaires (signées, seulement celles des éditeurs nommés dans `hostrix.toml`, lues puis acceptées par leur empreinte)
- [x] 42.5 Plugins signés (`hostrix plugins available` et `bring` : ceux d'un éditeur, vérifiés, puis approuvés comme avant)
- [x] 42.6 Gestion des versions (une version publiée ne change plus jamais ; le catalogue des éditeurs est relu chaque heure)
- [x] 42.7 Mise à jour et retour arrière (volumes copiés avant, bases sauvegardées ; une version qui ne démarre pas laisse la précédente ; retour avec ou sans les données)
- [x] 42.8 Vérification de sécurité (images figées par leur empreinte, rien lu sur le web à la construction, et ce que le service ferait est montré avant d'installer)
- [x] 42.9 Publication de plugins (`hostrix plugin publish`, `hostrix service publish` : un dossier signé à servir en HTTPS)
- [x] 42.10 Désinstallation complète (application, adresses, secrets, images, volumes, copies et bases ; `--keep-data` laisse les données)
- [x] 42.11 L'adresse d'un aperçu dans un commentaire de sa pull request (un seul, tenu à jour à chaque déploiement ; jamais essayé encore avec un vrai dépôt)

## Version 3.2 — Global Network et Edge

### Phase 43 · Edge Computing et CDN
Objectif : les applications au plus près des utilisateurs.

- [x] 43.1 Edge Runtime (`hostrix-node` répond sur les ports du web de sa machine avec le proxy du serveur : son cache, puis les instances qu'il fait tourner, puis le serveur ; essayé avec un vrai programme, jamais encore entre deux machines éloignées)
- [x] 43.2 Déploiement géographique (`[edge] nodes`, `regions`, `countries` ; les pays de `[placement]` valent quand `[edge]` n'en dit aucun)
- [x] 43.3 Cache HTTP distribué (RFC 9111, sur le serveur et à chaque bordure : une seule demande pour dix visiteurs, une réponse périmée quand l'application ne répond pas)
- [x] 43.4 CDN (règles par chemin, fichiers donnés par la bordure la plus proche que le DNS indique, `Cache-Status` sur chaque réponse)
- [x] 43.5 Routage selon la latence (`[routing] balance = "latency"` entre les instances et leurs régions ; la bordure qu'un visiteur atteint dépend du DNS de son domaine)
- [x] 43.6 Purge des caches (`hostrix purge` : tout, un chemin, un début, une étiquette ; à chaque déploiement aussi ; une bordure absente prend à son retour celles qu'elle a manquées)
- [x] 43.7 Distribution des certificats (envoyés par TLS mutuel avec les réglages, à chaque renouvellement ; les défis de Let's Encrypt passent par la bordure)
- [x] 43.8 Protection contre les abus (requêtes par seconde et par adresse, réseaux refusés, connexions par adresse ; une inondation du lien reste l'affaire de l'hébergeur)
- [x] 43.9 Synchronisation des configurations (comparées par leur empreinte, renvoyées dès qu'elles diffèrent, gardées par la bordure, qui continue sans le serveur)
- [x] 43.10 Mesure des performances par région (requêtes, erreurs, délais et part du cache dans la dernière heure : `hostrix edges`, `hostrix edge`, le tableau de bord)

### Phase 44 · Global Security et Identity
Objectif : une sécurité transversale.

- [x] 44.1 IAM centralisé
- [x] 44.2 Identités de services
- [x] 44.3 Zero Trust
- [x] 44.4 Autorisations contextuelles
- [x] 44.5 Gestion centralisée des clés
- [x] 44.6 Rotation des certificats
- [x] 44.7 Analyse des vulnérabilités
- [x] 44.8 SBOM et provenance
- [x] 44.9 Audit centralisé
- [x] 44.10 Politiques de conformité
- [x] 44.11 Détection des comportements anormaux
- [x] 44.12 Gestion des incidents de sécurité

## Version 4.0 — Cloud Business et écosystème

### Phase 45 · Billing et Cost Management
Objectif : mesurer et facturer, sans dépendre d'un fournisseur de paiement.

- [x] 45.1 Mesure de la consommation par ressource
- [x] 45.2 Heures de CPU et de RAM
- [x] 45.3 Facturation du stockage
- [x] 45.4 Facturation du trafic réseau
- [x] 45.5 Tarification configurable
- [x] 45.6 Plans et abonnements
- [x] 45.7 Historique des consommations
- [x] 45.8 Prévisions des dépenses
- [x] 45.9 Alertes de dépassement
- [x] 45.10 Export des factures
- [x] 45.11 Crédits et remises
- [x] 45.12 Rapprochement des consommations

### Phase 46 · Advanced Intelligence
Objectif : observer, diagnostiquer, proposer ; un humain valide ce qui est sensible. Prolonge `hostrix-healing`, sans le doubler.

- [x] 46.1 Prévisions des besoins en ressources
- [x] 46.2 Détection des surallocations
- [x] 46.3 Recommandations de placement
- [x] 46.4 Détection des coûts anormaux
- [x] 46.5 Analyse des incidents récurrents
- [x] 46.6 Propositions d'optimisation
- [x] 46.7 Estimation du coût avant déploiement
- [x] 46.8 Simulation de capacité
- [x] 46.9 Validation humaine : cause, confiance, risque, coût, retour arrière, délai de validité, conditions revérifiées avant d'agir
- [x] 46.10 Historique des recommandations et de leurs résultats

### Phase 47 · Applications mobiles complètes
Objectif : tout administrer depuis un téléphone ou une tablette.

- [ ] 47.1 ⏸ Application iOS
- [ ] 47.2 ⏸ Application iPadOS
- [ ] 47.3 ⏸ Application Android : les écrans et les échanges sont prêts (48.39) ; reste le paquet Android, qui attend l'accord pour une exception d'une ligne à `unsafe_code = forbid` (le point d'entrée qu'Android appelle)
- [ ] 47.4 ⏸ Application Android tablette
- [x] 47.5 Authentification sécurisée ; premier compte créé dans le navigateur avec un lien à usage unique
- [x] 47.6 Notifications push, sans compte Apple ni Google (Web Push) : sur Android et sur ordinateur dans le navigateur, sur iPhone une fois le tableau de bord sur l'écran d'accueil ; chacun choisit, par appareil, et n'est prévenu que de ce qu'il peut voir ; messages chiffrés pour l'appareil
- [x] 47.7 Approbation des actions sensibles
- [x] 47.8 Déploiement depuis un mobile
- [x] 47.9 Gestion du cloud complet
- [x] 47.10 Gestion des incidents
- [x] 47.11 Dashboard multi-régions
- [x] 47.12 Mode hors ligne en lecture seule, synchronisation contrôlée

### Phase 48 · Ultimate Cloud Production
Objectif : prouver, puis publier.

- [x] 48.1 Tests de charge globaux
- [x] 48.2 Tests de panne multi-régions
- [x] 48.3 Tests de restauration totale
- [ ] 48.4 ⏸ Audit de sécurité externe (la relecture interne est faite et ses corrections testées ; reste le regard d'un tiers)
- [x] 48.5 Vérification des permissions multi-tenant
- [x] 48.6 Tests de migrations de versions
- [x] 48.7 Tests de haute disponibilité
- [x] 48.8 Tests de facturation
- [x] 48.9 Documentation complète FR/EN/ES
- [x] 48.10 Démonstration du cloud complet : organisation, bases, fichiers, machines et réseau privé, région, facture, sur une machine (`scripts/demonstrate-cloud.py`) ; sur plusieurs vrais serveurs avec 32.6
- [ ] 48.11 ⏸ Publication de HOSTRIX Ultimate Cloud
- [x] 48.12 Les applications ne s'arrêtent plus quand HOSTRIX redémarre ou se met à jour (conteneurs et services `systemd` repris tels quels) ; la dernière version publiée, avec ses données, mise à jour vers la nouvelle à chaque envoi (`scripts/test-upgrade.py`)
- [x] 48.13 Les projets des frameworks courants se déploient tels que leurs outils les écrivent (vingt essayés, en natif et en conteneur) ; une image Docker garde son port et son utilisateur, et n'est en ligne que si elle écoute
- [x] 48.14 Chaque nuit, des projets neufs de ces frameworks, écrits par la dernière version de leurs outils, sont déployés tels quels sur un vrai hostrixd (`tools/frameworks.py`)
- [x] 48.15 Rust et .NET installés par HOSTRIX lui-même, comme Node.js, Python, Go et Java : leurs projets n'ont plus besoin de Docker
- [x] 48.16 Un projet fait pour Docker Compose dit de quoi il a besoin : variables, volumes, port et bases lus dans son `compose.yaml`, et proposés
- [x] 48.17 Deno et Fresh reconnus, installés et déployés, en natif et en conteneur
- [x] 48.18 PHP servi par FrankenPHP dans ses conteneurs, avec les extensions que demandent le projet et ses paquets
- [x] 48.19 Un Dockerfile n'importe où dans le projet, à l'étape voulue (`build.dockerfile`, `build.target`, ou `compose.yaml`)
- [x] 48.20 Un site en conteneur répond comme en natif (Caddy) : trouvé par l'essai de nuit des frameworks sur GitHub
- [x] 48.21 Lecture de 38 projets publics écrits par d'autres : VuePress, webpack, Middleman, nanoc, Pelican, Sphinx et les espaces de travail Rust à outils reconnus, un serveur de développement n'est plus mis en ligne
- [x] 48.22 152 autres projets publics lus : Nuxt 2, Laravel Mix, le dossier servi des projets PHP, les solutions .NET et leurs tests, Flask et Django tels qu'ils sont rangés, Vite présent pour les seuls tests
- [x] 48.23 Projets Java à plusieurs modules, et Maven et Gradle installés par HOSTRIX pour ceux qui viennent sans leur « wrapper »
- [x] 48.24 Dépôts Node.js à plusieurs paquets (npm, pnpm, Yarn, Bun, Turborepo) : construits depuis leur racine, avec ce que l'application utilise, et l'application distinguée des bibliothèques
- [x] 48.25 Elixir et Phoenix (projets « umbrella » compris) : reconnus, construits et démarrés dans l'image officielle, avec leur domaine, leurs variables et leurs migrations ; images de Java, Deno et .NET qui n'existaient pas corrigées, trouvées par l'essai de nuit
- [x] 48.26 Projets JavaScript d'il y a quelques années (webpack 4, node-sass, Next.js 9 à 12, pnpm 7 et 8, Phoenix 1.5) : construits avec le dernier Node.js sur lequel leurs outils marchent, d'après leur fichier de verrou
- [x] 48.27 Projets Python d'il y a quelques années : le dernier Python avec lequel marchent tous les paquets figés (table relevée sur PyPI par `tools/pins.py`), `pkg_resources` apporté à Gunicorn 20, Django sans `staticfiles`
- [x] 48.28 Projets Ruby, PHP, Rust et Java d'il y a quelques années : la dernière version qu'acceptent leurs paquets figés (Ruby 4.1 refusé par les gems d'avant sa sortie, Laravel 6 à 8 et leur `^7.3|^8.0`, `time` avant 0.3.35, ancien Gradle)
- [x] 48.29 Programmes et bibliothèques du système dont les projets ont besoin (FFmpeg, Chromium pour Puppeteer et Playwright, Tesseract, OpenSSL, clients MySQL et PostgreSQL…) : reconnus d'après les dépendances, ou nommés dans `app.packages`, `Aptfile`, `nixpacks.toml`, `railpack.json` ; installés dans l'image, vérifiés sur le serveur, qui passe la main à un conteneur quand il lui en manque un
- [x] 48.30 Processus de fond (Sidekiq, Celery, files de Laravel, planificateurs…) : reconnus dans le `Procfile` ou nommés dans `[workers.NOM]` ; ils suivent la version en service, ne tournent jamais en double, sont relancés, repris au redémarrage de HOSTRIX ; celui qui tombe sans cesse déclenche une alerte sans toucher au site
- [x] 48.31 Une application native qui écrit dans son dossier redémarre (elle était refusée, et dite « abîmée ») ; une instance qui s'arrête sans erreur, ou dont le conteneur est supprimé à la main, est relancée (elle restait affichée en marche)
- [x] 48.32 Commande exécutée une fois avant chaque nouvelle version (migrations) : `[deploy] command` ou `release` du `Procfile` ; son échec arrête le déploiement sans toucher à ce qui tourne ; les préversions des pull requests ne l'exécutent pas, ni les processus de fond, sauf demande
- [x] 48.33 Applications qui ne répondent à personne (robots Discord, Telegram, projets faits de processus de fond) : reconnues, ou `[health] running = true` ; il suffit qu'elles tournent, sans domaine ni mise en veille
- [x] 48.34 Migrations et travail de fond que rien ne lance : repérés (Django, Rails, Laravel, Prisma, Alembic… ; Sidekiq, Celery, files de Laravel…) et proposés, à accepter depuis le tableau de bord
- [x] 48.35 Les services d'un `compose.yaml` qui travaillent à côté du projet sont proposés comme processus de fond ; le service lu pour les variables et le port est celui qu'on atteint, quel que soit l'ordre des noms
- [x] 48.36 Commandes à heure fixe ou à un événement : `[[triggers]]` avec `command`, dans une instance à elle avec la version en production ; jamais deux à la fois, un essai, une alerte si elle échoue
- [x] 48.37 Projets venus d'un autre hébergeur : `render.yaml`, `railway.toml`, `fly.toml` et `app.json` lus ; démarrage et chemin de santé suivis ; migrations, processus de fond, tâches à heure fixe, variables, disques et bases proposés ; planificateur de Laravel repéré
- [x] 48.38 Ce qu'un projet demande, depuis le téléphone : chaque proposition nommée en clair, modifiable, reprise si l'on change d'avis, puis déployée du même écran ; essayé au doigt sur un vrai HOSTRIX
- [x] 48.39 `hostrix-app` : le tableau de bord sans navigateur, dans une fenêtre sur ordinateur (adresse du serveur, session gardée pour soi, direct, fichiers) ; la base de l'application Android
- [x] 48.40 Les dépôts Nx : leurs applications sans script (`project.json`, ou `nx` dans `package.json`) sont construites par Nx depuis la racine et démarrées depuis ce qu'il produit (Angular avec ou sans serveur, Next.js, Vite, NestJS, Express, Fastify) ; un Next.js récent dans un dépôt de plusieurs paquets se construit à nouveau en natif
- [x] 48.41 Plusieurs applications dans un dépôt (`backend/` et `frontend/`) : le dossier de chacune se choisit dans ses réglages, depuis le téléphone, et chaque dossier peut avoir son `hostrix.toml`
- [x] 48.42 Un envoi ne redéploie que les applications qu'il touche, quand un dépôt en porte plusieurs ; les réglages de `hostrix.toml` restés sans effet (`[deploy] auto` et `branch`, `[build] memory_mib` et `timeout_secs`) font ce que la documentation dit
- [x] 48.43 Les clés que seule l'application utilise (`APP_KEYS`, `JWT_SECRET`…) sont fabriquées en une touche, depuis le téléphone ; un démarrage raté dit ce que l'application attend encore ; Strapi est connu (clés, fichiers, base SQLite)
- [x] 48.44 Une clé, un volume, une instance de plus ou une mise en sommeil ne refont plus la construction : redéployer prend quelques secondes
- [x] 48.45 La base de données d'une application créée en une touche dans ses réglages, donnée et suivie jusqu'au déploiement ; l'installateur permet les bases quand Docker est là ; essais avec Django, Prisma 7 et Prisma 8 sur un vrai PostgreSQL
- [x] 48.46 Une version qui ouvre son port puis s'arrête n'est plus mise en ligne : la précédente continue
- [x] 48.47 Les bases de données et les buckets du serveur se permettent depuis leur page, sans terminal : HOSTRIX redémarre de lui-même, et retire le choix s'il ne démarre pas avec
- [x] 48.48 Les sauvegardes du serveur vont dans un bucket choisi depuis le téléphone : essayé avant d'être gardé, sa phrase secrète dite une fois, et ce qu'il contient affiché ; une sauvegarde est due depuis la dernière, plus depuis le démarrage
- [x] 48.49 Qui est prévenu se choisit depuis la page Alertes, sans terminal ni redémarrage : Slack, Discord, ntfy, Telegram, e-mail ou webhook, essayé avant d'être gardé ; un budget dépassé arrive enfin aux canaux
- [x] 48.50 Un serveur sans nom de domaine s'ouvre depuis un téléphone : tableau de bord en HTTPS à son adresse IP, avec un vrai certificat (Let's Encrypt, renouvelé seul), dès l'installation
- [x] 48.51 Le nom de HOSTRIX se choisit depuis la page Serveur : vérifié, son certificat obtenu avant de changer, l'adresse d'avant gardée ; un domaine d'application se vérifie sur un serveur tout juste installé, sans rien régler
- [x] 48.52 Les données d'une application se ramènent depuis le téléphone, d'une de ses sauvegardes ou d'une du serveur ; son rythme de sauvegarde et sa durée de garde s'y choisissent aussi
- [x] 48.53 Un deuxième serveur rejoint le premier avec une seule ligne, donnée par la page Nœuds : à usage unique, valable une heure ; les nœuds passent par le port 443, rien à ouvrir
- [x] 48.54 Les nœuds et la recherche des vulnérabilités s'activent depuis leurs pages ; un nœud se retire depuis la sienne et son nom peut resservir
- [x] 48.55 Une application va sur les nœuds depuis ses réglages, sans changer son dépôt
- [x] 48.56 La connexion avec Google, GitLab, Microsoft ou son propre fournisseur se choisit depuis la page Utilisateurs, par le propriétaire : essayée, puis utilisée aussitôt
- [x] 48.57 Ce qu'une action répond se voit où que soit la page : en bas de l'écran quand sa place, en haut, n'est pas visible
- [x] 48.58 Comment tourne une application (programme ou conteneur) et comment une nouvelle version prend la place de l'ancienne se choisissent dans ses réglages
- [x] 48.59 Ce qu'on tape continue pendant que la page change au-dessus : un champ perdait son curseur dès qu'un message ou une liste bougeait
- [x] 48.60 Qui d'autre travaille sur une application, lesquelles elle appelle et combien d'instances elle peut avoir se décident dans ses réglages ; un compte se délie du fournisseur dans la page Utilisateurs
- [x] 48.61 Changer de téléphone : le second facteur s'enlève et ses codes se refont depuis la page du compte
- [x] 48.62 Un autre environnement, une autre branche, un autre dépôt se choisissent dans les réglages d'une application ; un environnement a son adresse sous le domaine de base dès sa création
- [x] 48.63 Le domaine des applications se choisit depuis la page Serveur : chacune a aussitôt son adresse, celles qui étaient déjà là aussi
- [x] 48.64 Les aperçus des demandes de fusion s'activent depuis la page GitHub
- [x] 48.65 La page d'une application l'ouvre : ses adresses sont des liens, avec leur environnement ; sans adresse, elle dit comment en avoir une
- [x] 48.66 Redémarrer et revenir en arrière valent pour chaque environnement, plus seulement la production
- [x] 48.67 GitHub suit l'adresse de HOSTRIX quand elle change ; restauré sur un autre serveur, il le dit et les pushes s'y envoient d'un toucher
- [x] 48.68 N'importe quel dépôt Git se déploie en collant son adresse : GitLab, Codeberg, Bitbucket, son propre serveur, ou GitHub sans App
- [x] 48.69 HOSTRIX regarde lui-même les branches suivies : rien n'est à brancher ailleurs que sur GitHub, et un push manqué pendant un arrêt est rattrapé
- [x] 48.70 Un dépôt privé ailleurs que sur GitHub se lit avec un jeton de son serveur, essayé avant d'être gardé
- [x] 48.71 Beaucoup de pushes d'un coup ne lisent plus tous les dépôts en même temps : la mémoire reste basse
- [x] 48.72 Les dépôts Nx récents (24.2) se construisent de nouveau sur le serveur : la construction a une racine à elle, le système y reste en lecture seule
- [x] 48.73 La première organisation se crée depuis la page qui en a besoin (bases, buckets, services, facturation)
- [x] 48.74 L'arrêt de HOSTRIX finit toujours : ce qui ne répond plus est laissé là puis repris, la dernière sauvegarde est toujours écrite ; une image qui n'arrive plus est redemandée
- [x] 48.75 Une suppression regrettée ne perd rien : les volumes d'une application supprimée sont gardés 30 jours et se rendent depuis le téléphone ; ceux d'un service désinstallé « en gardant ses données » restent vraiment
- [x] 48.76 Les dernières requêtes d'une application se lisent depuis le téléphone : les échecs, les lentes, et ce que l'application en a écrit
- [x] 48.77 Un secret qui a fui se révoque depuis le téléphone : ses anciennes valeurs sont effacées, et ce qui les tient encore est nommé
- [x] 48.78 Sur un téléphone, une seule ligne reste au-dessus des pages : la recherche, la langue, les couleurs et le compte sont sous « Menu »
- [x] 48.79 Une commande se lance une fois depuis le téléphone (créer un administrateur, remplir la base), avec la version en production, et montre ce qu'elle a écrit ; `hostrix run` au terminal
- [x] 48.80 Ce que HOSTRIX a réparé de lui-même se lit sur la page « À approuver »
- [x] 48.81 Les moteurs de recherche ne montrent plus les préversions ni les environnements d'essai : seule la production se référence
- [x] 48.82 Un site se ferme pour travaux depuis le téléphone, avec votre message ; vous entrez toujours, et il se rouvre d'un geste
- [x] 48.83 Quand une application ne répond pas, le visiteur lit une page claire dans sa langue, plus une ligne technique en anglais
- [x] 48.84 `www.monsite.com` mène à `monsite.com` (ou l'inverse), ajouté d'un geste depuis le téléphone
- [x] 48.85 Les données d’une base hébergée ailleurs (PostgreSQL, MariaDB, MySQL) viennent ici par son adresse, depuis le téléphone
- [x] 48.86 Un mot de passe pour les visiteurs d’un site : le montrer à un client avant son ouverture, sans compte, depuis le téléphone
- [x] 48.87 Un site qui vient de Netlify, Cloudflare Pages ou Vercel n’a rien à changer : `_redirects`, `_headers`, `netlify.toml` et `vercel.json` sont lus
- [x] 48.88 Un site dont les textes s’écrivent ailleurs (Contentful, Strapi, Sanity…) est reconstruit quand ils changent, par une adresse donnée depuis le téléphone ; « Tout reconstruire »
- [x] 48.89 Des variables partagées par toutes les applications d’un projet, écrites une fois depuis le téléphone ; ce que chacune a en propre passe devant
- [x] 48.90 Les journaux envoyés ailleurs au fur et à mesure (OpenTelemetry : Grafana, Datadog, un collecteur…), ceux d’une application ou de toutes, choisis depuis le téléphone ; ils se lisent sans relire tout ce qui a été écrit
- [x] 48.91 Emporter tout ce que contient une base dans un seul fichier, lisible par n’importe quel serveur de son moteur, depuis le téléphone ou un terminal
- [x] 48.92 Un champ ne commence plus par ce qui a été tapé dans le précédent, sur un téléphone, quand la page bouge pendant qu’on la touche
- [x] 48.93 Télécharger tout ce que contient un volume, dans un seul fichier, depuis le téléphone ou un terminal
- [x] 48.94 L’aperçu d’une demande de fusion demande le mot de passe des visiteurs de la production, au lieu d’être ouvert à tous
- [x] 48.95 Les secrets donnés aux constructions servent aussi à celles des images (un registre privé, par exemple), sans rester dans aucune couche
- [x] 48.96 Choisir depuis le téléphone si un secret sert aux constructions, aux instances ou aux deux ; ceux partagés par un projet aussi, avec révocation et retour en arrière
- [x] 48.97 Construire à partir d'images privées (`ghcr.io`, GitLab, Docker Hub…) : un compte par registre, essayé avant d'être gardé, donné depuis le téléphone
- [x] 48.98 Créer une application depuis une image déjà construite (`ghost:5`, `ghcr.io/…`), sans dépôt : port et dossiers lus dans l'image, empreinte épinglée à chaque déploiement, retour en arrière sur l'image exacte
- [x] 48.99 Une application faite d’une image peut suivre ses nouvelles versions toute seule (cherchées chaque heure), au choix ; une version qui ne répond pas n’est pas mise en ligne
- [x] 48.100 Revenir à la valeur qu’avait un secret avant la dernière, depuis le téléphone, sans qu’elle sorte du serveur
- [x] 48.101 Une page d’état publique (`/status/nom`), lisible sans compte : les applications choisies, leurs 30 derniers jours, leurs incidents et un mot aux visiteurs, faite depuis le téléphone
- [x] 48.102 Copier une base de données et la donner à un seul environnement, depuis le téléphone : `staging` a les données de la production sans jamais y écrire
- [x] 48.103 Créer un environnement à partir d’un autre : ses variables et sa taille, sauf ce qu’on dit
- [x] 48.104 Mettre en ligne sans dépôt : un `.zip`, un `.tar.gz` ou une page seule choisis sur le téléphone, ou un dossier de l’ordinateur avec `hostrix send`
