//! The texts of the dashboard, in English, French and Spanish.
//!
//! The English text is the key: [`t`] answers it in the language of the
//! frame being drawn ([`speak`], set by the dashboard at each frame), and
//! as it is when nothing translates it. What the server says itself (the
//! message of a check, of an error, of an incident) stays as the API
//! wrote it, in English.
//!
//! A test reads the sources: every text given to [`t`] or [`n`] has its
//! French and its Spanish here, and nothing here is left unused.

use std::cell::Cell;

/// A language of the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    /// English.
    #[default]
    En,
    /// French.
    Fr,
    /// Spanish.
    Es,
}

impl Lang {
    /// Every language, in the order they are offered.
    pub const ALL: [Lang; 3] = [Lang::En, Lang::Fr, Lang::Es];

    /// Its code: `en`, `fr`, `es`.
    pub const fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Fr => "fr",
            Lang::Es => "es",
        }
    }

    /// Its name, in itself.
    pub const fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Fr => "Français",
            Lang::Es => "Español",
        }
    }

    /// The language of a tag of a browser (`fr`, `fr-FR`, `es_MX`…), when
    /// it is one of these.
    pub fn from_tag(tag: &str) -> Option<Lang> {
        let primary = tag
            .split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        Lang::ALL.into_iter().find(|lang| lang.code() == primary)
    }
}

thread_local! {
    /// The language of the frame being drawn.
    static CURRENT: Cell<Lang> = const { Cell::new(Lang::En) };
}

/// Speaks `lang` from now on, on this thread.
pub fn speak(lang: Lang) {
    CURRENT.with(|current| current.set(lang));
}

/// The language spoken on this thread.
pub fn spoken() -> Lang {
    CURRENT.with(Cell::get)
}

fn translated(text: &str) -> Option<&'static str> {
    let lang = spoken();
    if lang == Lang::En {
        return None;
    }
    TEXTS
        .iter()
        .chain(WORDS)
        .find(|row| row.0 == text)
        .map(|row| if lang == Lang::Fr { row.1 } else { row.2 })
}

/// `text` in the language spoken.
pub fn t(text: &'static str) -> &'static str {
    translated(text).unwrap_or(text)
}

/// A word the server sent (a state, a role), in the language spoken when
/// it is one this file knows; as it is otherwise.
pub fn tw(word: &str) -> &str {
    translated(word).unwrap_or(word)
}

/// Marks `text` as one to translate later with [`t`]: a title kept in a
/// table, say.
pub const fn n(text: &'static str) -> &'static str {
    text
}

/// `template` with each `{}` replaced by the next of `values`.
pub fn fill(template: &str, values: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut values = values.iter();
    let mut rest = template;
    while let Some(at) = rest.find("{}") {
        out.push_str(&rest[..at]);
        out.push_str(values.next().copied().unwrap_or_default());
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

/// The texts of the interface: English, French, Spanish.
pub(crate) static TEXTS: &[(&str, &str, &str)] = &[
    (
        "It is as it was then. What it holds now can be gone back to as well.",
        "Elle est comme elle était alors. On peut aussi revenir à ce qu'elle contient maintenant.",
        "Está como estaba entonces. También se puede volver a lo que contiene ahora.",
    ),
    (
        "It can go back to any second (UTC):",
        "Elle peut revenir à n'importe quelle seconde (UTC) :",
        "Puede volver a cualquier segundo (UTC):",
    ),
    ("now", "maintenant", "ahora"),
    ("from {} to {}", "de {} à {}", "de {} a {}"),
    (
        "When, like 2026-12-24 03:15; nothing: as it was last kept",
        "Quand, comme 2026-12-24 03:15 ; rien : comme elle a été gardée en dernier",
        "Cuándo, como 2026-12-24 03:15; nada: como se guardó por última vez",
    ),
    (
        "It is not backed up: {}",
        "Elle n'est pas sauvegardée : {}",
        "No tiene copia de seguridad: {}",
    ),
    (
        "It did not go to the version {}: {}",
        "Elle n'est pas passée à la version {} : {}",
        "No pasó a la versión {}: {}",
    ),
    ("To the version {}", "Vers la version {}", "A la versión {}"),
    (
        "It is copied whole first, then stops until it is done. If the new version does not start, the one before comes back.",
        "Elle est d'abord copiée en entier, puis s'arrête jusqu'à la fin. Si la nouvelle version ne démarre pas, la précédente revient.",
        "Primero se copia entera, luego se detiene hasta terminar. Si la nueva versión no arranca, vuelve la anterior.",
    ),
    ("Update to {}", "Passer à {}", "Pasar a {}"),
    (
        "Followed on {}, {} s behind",
        "Suivie sur {}, {} s de retard",
        "Seguida en {}, {} s de retraso",
    ),
    (
        "Followed no more on {}",
        "N'est plus suivie sur {}",
        "Ya no se sigue en {}",
    ),
    (
        "Being copied to {}",
        "En cours de copie vers {}",
        "Copiándose a {}",
    ),
    (
        "It stayed on {}: {}",
        "Elle est restée sur {} : {}",
        "Se quedó en {}: {}",
    ),
    (
        "Lost on {}: its standby on {} took its place",
        "Perdue sur {} : sa base de secours sur {} a pris sa place",
        "Perdida en {}: su base de reserva en {} tomó su lugar",
    ),
    ("To the server {}", "Vers le serveur {}", "Al servidor {}"),
    (
        "It stops for a few seconds, loses nothing, and keeps its address. If it is already lost, what was written last may be missing.",
        "Elle s'arrête quelques secondes, ne perd rien et garde son adresse. Si elle est déjà perdue, ce qui a été écrit en dernier peut manquer.",
        "Se detiene unos segundos, no pierde nada y conserva su dirección. Si ya está perdida, puede faltar lo último que se escribió.",
    ),
    (
        "One more standby",
        "Une base de secours de plus",
        "Una base de reserva más",
    ),
    (
        "One standby less",
        "Une base de secours de moins",
        "Una base de reserva menos",
    ),
    ("Go to {}", "Aller sur {}", "Ir a {}"),
    (
        "It could not be put back: {} (UTC)",
        "Elle n'a pas pu revenir en arrière : {} (UTC)",
        "No pudo volver atrás: {} (UTC)",
    ),
    (
        "Back it up now",
        "La sauvegarder maintenant",
        "Guardarla ahora",
    ),
    ("Go back to…", "Revenir à…", "Volver a…"),
    ("no window", "aucune fenêtre", "ninguna ventana"),
    (
        "the request cannot be made",
        "la requête ne peut pas être faite",
        "la petición no se puede hacer",
    ),
    ("the network failed", "le réseau a échoué", "la red falló"),
    ("not a response", "pas une réponse", "no es una respuesta"),
    ("{} d {} h", "{} j {} h", "{} d {} h"),
    ("{} h {} min", "{} h {} min", "{} h {} min"),
    ("{} min", "{} min", "{} min"),
    ("{} s", "{} s", "{} s"),
    (
        "the server answered oddly: {}",
        "le serveur a répondu bizarrement : {}",
        "el servidor respondió de forma extraña: {}",
    ),
    (
        "Your session ended: sign in again.",
        "Votre session est terminée : reconnectez-vous.",
        "Su sesión terminó: inicie sesión de nuevo.",
    ),
    ("Nothing ran.", "Rien n'a tourné.", "Nada se ejecutó."),
    (
        "CPU {} % (at most {} %) · memory {} (at most {}) · volumes {}",
        "CPU {} % (au plus {} %) · mémoire {} (au plus {}) · volumes {}",
        "CPU {} % (como máximo {} %) · memoria {} (como máximo {}) · volúmenes {}",
    ),
    ("{} request(s)", "{} requête(s)", "{} petición(es)"),
    ("{} % available", "{} % disponible", "{} % disponible"),
    ("{} failed", "{} en échec", "{} fallida(s)"),
    (
        "network in {}, out {}",
        "réseau entrant {}, sortant {}",
        "red entrante {}, saliente {}",
    ),
    ("no request", "aucune requête", "ninguna petición"),
    (
        " ({} unanswered)",
        " ({} sans réponse)",
        " ({} sin respuesta)",
    ),
    (
        "v{} · {} kept",
        "v{} · {} gardée(s)",
        "v{} · {} guardada(s)",
    ),
    (
        "{} deployment(s) asked.",
        "{} déploiement(s) demandé(s).",
        "{} despliegue(s) pedido(s).",
    ),
    (
        "{} restart(s) asked.",
        "{} redémarrage(s) demandé(s).",
        "{} reinicio(s) pedido(s).",
    ),
    ("Refused: {}", "Refusé : {}", "Rechazado: {}"),
    (
        "Asked: the node follows.",
        "Demandé : le nœud suit.",
        "Pedido: el nodo lo sigue.",
    ),
    (
        "The test was sent to every channel.",
        "Le test a été envoyé à chaque canal.",
        "La prueba se envió a cada canal.",
    ),
    (
        "{} channel(s) failed: see below.",
        "{} canal(aux) en échec : voir ci-dessous.",
        "{} canal(es) fallaron: vea abajo.",
    ),
    ("{} points here.", "{} pointe ici.", "{} apunta aquí."),
    (
        "The user was created.",
        "L'utilisateur a été créé.",
        "El usuario fue creado.",
    ),
    ("live", "en direct", "en directo"),
    ("connecting", "connexion", "conectando"),
    ("offline", "hors ligne", "sin conexión"),
    ("Sign out", "Se déconnecter", "Cerrar sesión"),
    ("Sign in", "Se connecter", "Iniciar sesión"),
    (
        "The server cannot be reached: {}",
        "Le serveur est injoignable : {}",
        "No se alcanza el servidor: {}",
    ),
    ("Try again", "Réessayer", "Reintentar"),
    (
        "Up for {}",
        "En marche depuis {}",
        "En marcha desde hace {}",
    ),
    ("E-mail", "E-mail", "Correo"),
    ("Password", "Mot de passe", "Contraseña"),
    (
        "Code (two-factor authentication)",
        "Code (double authentification)",
        "Código (autenticación en dos pasos)",
    ),
    (
        "Sign in with {}",
        "Se connecter avec {}",
        "Iniciar sesión con {}",
    ),
    (
        "The provider signed nobody in.",
        "Le fournisseur n'a connecté personne.",
        "El proveedor no ha identificado a nadie.",
    ),
    ("Signing in…", "Connexion…", "Iniciando sesión…"),
    ("Loading…", "Chargement…", "Cargando…"),
    ("The server", "Le serveur", "El servidor"),
    ("Refresh", "Actualiser", "Actualizar"),
    (
        "Something needs attention now",
        "Quelque chose demande de l'attention maintenant",
        "Algo necesita atención ahora",
    ),
    (
        "Something needs attention soon",
        "Quelque chose demandera bientôt de l'attention",
        "Algo necesitará atención pronto",
    ),
    ("Everything is fine", "Tout va bien", "Todo va bien"),
    ("Domains", "Domaines", "Dominios"),
    ("None yet.", "Aucun pour l'instant.", "Ninguno todavía."),
    ("verified", "vérifié", "verificado"),
    ("not pointing here", "ne pointe pas ici", "no apunta aquí"),
    ("Applications", "Applications", "Aplicaciones"),
    ("Overview", "Vue d'ensemble", "Resumen"),
    ("Logs", "Journaux", "Registros"),
    ("Monitoring", "Supervision", "Supervisión"),
    ("Domains & SSL", "Domaines et SSL", "Dominios y SSL"),
    ("Variables", "Variables", "Variables"),
    (
        "What the application finds in its environment. They replace those of hostrix.toml.",
        "Ce que l'application trouve dans son environnement. Elles remplacent celles de hostrix.toml.",
        "Lo que la aplicación encuentra en su entorno. Reemplazan las de hostrix.toml.",
    ),
    (
        "Changed since what runs was deployed.",
        "Modifiées depuis le dernier déploiement.",
        "Cambiadas desde el último despliegue.",
    ),
    ("Apply now", "Appliquer maintenant", "Aplicar ahora"),
    (
        "No variable yet.",
        "Aucune variable pour l'instant.",
        "Todavía no hay variables.",
    ),
    (
        "secret, of the application",
        "secret, de l'application",
        "secreto, de la aplicación",
    ),
    ("secret", "secret", "secreto"),
    ("Change", "Modifier", "Cambiar"),
    (
        "Paste a whole .env",
        "Coller un .env entier",
        "Pegar un .env entero",
    ),
    (
        "NAME (like LOG_LEVEL)",
        "NOM (comme LOG_LEVEL)",
        "NOMBRE (como LOG_LEVEL)",
    ),
    (
        "Secret: its value never comes back",
        "Secret : sa valeur n'est plus jamais affichée",
        "Secreto: su valor no se vuelve a mostrar",
    ),
    (
        "What is named or looks like a secret (API_TOKEN, a private key) is kept as one.",
        "Ce qui porte le nom ou la forme d'un secret (API_TOKEN, une clé privée) est gardé comme tel.",
        "Lo que tiene nombre o forma de secreto (API_TOKEN, una clave privada) se guarda como tal.",
    ),
    ("Save", "Enregistrer", "Guardar"),
    (
        "Save and apply",
        "Enregistrer et appliquer",
        "Guardar y aplicar",
    ),
    (
        "Saved: used from the next deployment.",
        "Enregistré : utilisé dès le prochain déploiement.",
        "Guardado: se usa desde el próximo despliegue.",
    ),
    (
        "Being deployed again with these variables.",
        "Redéploiement en cours avec ces variables.",
        "Desplegándose de nuevo con estas variables.",
    ),
    (
        "Left aside (HOSTRIX sets it, or a secret without a value): {}.",
        "Laissé de côté (HOSTRIX le définit, ou un secret sans valeur) : {}.",
        "Dejado aparte (HOSTRIX lo define, o un secreto sin valor): {}.",
    ),
    ("Secrets", "Secrets", "Secretos"),
    ("Deployments", "Déploiements", "Despliegues"),
    ("Backups", "Sauvegardes", "Copias de seguridad"),
    (
        "No backup is known yet.",
        "Aucune sauvegarde n'est connue pour l'instant.",
        "Todavía no se conoce ninguna copia.",
    ),
    (
        "Would be lost now: {} · at worst over 30 days: {}",
        "Serait perdu maintenant : {} · au pire sur 30 jours : {}",
        "Se perdería ahora: {} · en el peor momento de 30 días: {}",
    ),
    (" · allowed: {} h", " · permis : {} h", " · permitido: {} h"),
    (
        "Time to be back: not measured yet",
        "Durée du retour : pas encore mesurée",
        "Tiempo de vuelta: sin medir todavía",
    ),
    (
        "Time to be back: {}, at the last restore",
        "Durée du retour : {}, à la dernière restauration",
        "Tiempo de vuelta: {}, en la última restauración",
    ),
    (
        " · allowed: {} min",
        " · permis : {} min",
        " · permitido: {} min",
    ),
    (
        "Held by the backups of the whole server only",
        "Seulement dans les sauvegardes du serveur entier",
        "Solo en las copias del servidor entero",
    ),
    (
        "No volume: nothing to back up",
        "Aucun volume : rien à sauvegarder",
        "Ningún volumen: nada que copiar",
    ),
    (
        "The first one is to come",
        "La première est à venir",
        "La primera está por venir",
    ),
    ("Fine", "Tout va bien", "Todo bien"),
    (
        "Not on every destination",
        "Pas sur toutes les destinations",
        "No en todos los destinos",
    ),
    ("Late", "En retard", "Con retraso"),
    (
        "One that is kept does not restore",
        "L'une de celles conservées ne se restaure pas",
        "Una de las conservadas no se restaura",
    ),
    (
        "The last one failed",
        "La dernière a échoué",
        "La última falló",
    ),
    (
        "The last one is being restored aside: refresh to see how it went.",
        "La dernière est restaurée à part : actualisez pour voir le résultat.",
        "La última se está restaurando aparte: actualice para ver el resultado.",
    ),
    (
        "A backup is being made: refresh to see how it went.",
        "Une sauvegarde est en cours : actualisez pour voir le résultat.",
        "Se está haciendo una copia: actualice para ver el resultado.",
    ),
    (
        "Every {} h, to {}",
        "Toutes les {} h, vers {}",
        "Cada {} h, hacia {}",
    ),
    (
        "One is being made, or restored.",
        "Une sauvegarde ou une restauration est en cours.",
        "Hay una copia o una restauración en curso.",
    ),
    (
        "The next one: {} (UTC)",
        "La prochaine : {} (UTC)",
        "La próxima: {} (UTC)",
    ),
    ("Back up now", "Sauvegarder maintenant", "Copiar ahora"),
    (
        "Check the last one",
        "Vérifier la dernière",
        "Comprobar la última",
    ),
    (
        "Checked {} (UTC), from {}: {}",
        "Vérifiée le {} (UTC), depuis {} : {}",
        "Comprobada el {} (UTC), desde {}: {}",
    ),
    (
        "To restore one: hostrix backups <app> restore",
        "Pour en restaurer une : hostrix backups <app> restore",
        "Para restaurar una: hostrix backups <app> restore",
    ),
    (
        "{} — deploying",
        "{} — déploiement en cours",
        "{} — desplegando",
    ),
    ("{} of 19: {}", "{} sur 19 : {}", "{} de 19: {}"),
    (
        "None yet: push to its branch.",
        "Aucun pour l'instant : poussez sur sa branche.",
        "Ninguno todavía: haga push a su rama.",
    ),
    ("Dark", "Sombre", "Oscuro"),
    ("Light", "Clair", "Claro"),
    (
        "Search: applications, nodes, pages",
        "Rechercher : applications, nœuds, pages",
        "Buscar: aplicaciones, nodos, páginas",
    ),
    ("Nothing found.", "Rien trouvé.", "Nada encontrado."),
    (
        "Clear the search",
        "Effacer la recherche",
        "Borrar la búsqueda",
    ),
    (
        "No application yet.",
        "Aucune application pour l'instant.",
        "Ninguna aplicación todavía.",
    ),
    (
        "No longer a favorite",
        "Retirer des favoris",
        "Quitar de favoritos",
    ),
    (
        "Keep first, as a favorite",
        "Garder en tête, en favori",
        "Mantener primero, como favorito",
    ),
    (
        "Deploying: step {} of 19, {}",
        "Déploiement : étape {} sur 19, {}",
        "Desplegando: paso {} de 19, {}",
    ),
    ("Select none", "Ne rien sélectionner", "No seleccionar nada"),
    ("Select all", "Tout sélectionner", "Seleccionar todo"),
    (
        "{} answer(s) awaited…",
        "{} réponse(s) attendue(s)…",
        "{} respuesta(s) en espera…",
    ),
    (
        "{} selected:",
        "{} sélectionnée(s) :",
        "{} seleccionada(s):",
    ),
    ("Restart", "Redémarrer", "Reiniciar"),
    ("Deploy", "Déployer", "Desplegar"),
    ("Nodes", "Nœuds", "Nodos"),
    (
        "This server runs alone: no node. A cluster starts with [cluster] in its configuration.",
        "Ce serveur tourne seul : aucun nœud. Un cluster commence par [cluster] dans sa configuration.",
        "Este servidor funciona solo: ningún nodo. Un clúster empieza con [cluster] en su configuración.",
    ),
    ("never", "jamais", "nunca"),
    (
        "{} instance(s) · last heard {}",
        "{} instance(s) · entendu pour la dernière fois {}",
        "{} instancia(s) · oído por última vez {}",
    ),
    ("Drain", "Vider", "Vaciar"),
    ("Regions", "Régions", "Regiones"),
    ("Saved.", "Enregistré.", "Guardado."),
    (
        "Copies elsewhere",
        "Copies ailleurs",
        "Copias en otro lugar",
    ),
    (
        "Nothing is copied away from this server: to, in [copies], says where.",
        "Rien n'est copié hors de ce serveur : to, dans [copies], dit où.",
        "Nada se copia fuera de este servidor: to, en [copies], dice dónde.",
    ),
    (
        "No copy yet: the first one is to come.",
        "Pas encore de copie : la première est à venir.",
        "Aún no hay copia: la primera está por llegar.",
    ),
    ("copied", "copié", "copiado"),
    (
        "As it was: {} (UTC)",
        "Tel qu'au : {} (UTC)",
        "Tal como estaba: {} (UTC)",
    ),
    (
        "Read again, whole: {} (UTC)",
        "Relue en entier : {} (UTC)",
        "Releída entera: {} (UTC)",
    ),
    (
        "Put back: {} (UTC)",
        "Remise : {} (UTC)",
        "Repuesta: {} (UTC)",
    ),
    ("Copy now", "Copier maintenant", "Copiar ahora"),
    ("Put back", "Remettre", "Reponer"),
    ("Which copy?", "Quelle copie ?", "¿Qué copia?"),
    (
        "What is missing comes back; what is there stays as it is.",
        "Ce qui manque revient ; ce qui est là reste tel quel.",
        "Vuelve lo que falta; lo que está se queda como está.",
    ),
    (
        "What it holds since, and its snapshots, are lost. A machine that runs is stopped for it, then started again.",
        "Ce qu'il contient depuis, et ses instantanés, sont perdus. Une machine qui tourne est arrêtée pour cela, puis redémarrée.",
        "Lo que contiene desde entonces, y sus instantáneas, se pierden. Una máquina en marcha se detiene para ello y luego se vuelve a iniciar.",
    ),
    ("Cancel", "Annuler", "Cancelar"),
    ("Confirm", "Confirmer", "Confirmar"),
    ("Move", "Déplacer", "Mover"),
    ("Here", "Ici", "Aquí"),
    ("Zone {}", "Zone {}", "Zona {}"),
    ("Server {}", "Serveur {}", "Servidor {}"),
    (
        "{} application(s)",
        "{} application(s)",
        "{} aplicación(es)",
    ),
    ("last seen {} (UTC)", "vu le {} (UTC)", "visto el {} (UTC)"),
    (
        "takes no orders",
        "ne prend pas d'ordres",
        "no acepta órdenes",
    ),
    (
        "In a region of {}",
        "Dans une région de {}",
        "En una región de {}",
    ),
    ("since {} (UTC)", "depuis le {} (UTC)", "desde el {} (UTC)"),
    (
        "This server goes on alone.",
        "Ce serveur continue seul.",
        "Este servidor sigue solo.",
    ),
    (
        "{} event(s) wait to be said",
        "{} événement(s) en attente d'envoi",
        "{} evento(s) esperan para enviarse",
    ),
    (
        "Servers of the Control Plane",
        "Serveurs du Control Plane",
        "Servidores del Control Plane",
    ),
    ("leads", "dirige", "dirige"),
    ("does not answer", "ne répond pas", "no responde"),
    (
        "ready to take over",
        "prêt à prendre le relais",
        "listo para tomar el relevo",
    ),
    ("joining", "en train de rejoindre", "uniéndose"),
    (
        "Give it the lead",
        "Lui donner la direction",
        "Darle la dirección",
    ),
    (
        "HOSTRIX is away for some seconds.",
        "HOSTRIX s'absente quelques secondes.",
        "HOSTRIX se ausenta unos segundos.",
    ),
    (
        "The loss of one more server would stop HOSTRIX.",
        "La perte d'un serveur de plus arrêterait HOSTRIX.",
        "La pérdida de un servidor más detendría HOSTRIX.",
    ),
    (
        "{} more server(s) may be lost",
        "{} serveur(s) de plus peuvent être perdus",
        "{} servidor(es) más pueden perderse",
    ),
    ("this server", "ce serveur", "este servidor"),
    ("In no zone", "Dans aucune zone", "En ninguna zona"),
    ("{} instance(s)", "{} instance(s)", "{} instancia(s)"),
    (
        "{} cores, {} GiB of memory",
        "{} cœurs, {} Gio de mémoire",
        "{} núcleos, {} GiB de memoria",
    ),
    (
        "Free on its nodes: {} cores, {} GiB of memory, {} GiB of disk",
        "Libre sur ses nœuds : {} cœurs, {} Gio de mémoire, {} Gio de disque",
        "Libre en sus nodos: {} núcleos, {} GiB de memoria, {} GiB de disco",
    ),
    (
        "Where is {}? Choose its zone.",
        "Où est {} ? Choisissez sa zone.",
        "¿Dónde está {}? Elija su zona.",
    ),
    (
        "Country, in two letters (FR)",
        "Pays, en deux lettres (FR)",
        "País, en dos letras (FR)",
    ),
    ("New zone", "Nouvelle zone", "Nueva zona"),
    ("New region", "Nouvelle région", "Nueva región"),
    (
        "Name, in lowercase letters (paris)",
        "Nom, en lettres minuscules (paris)",
        "Nombre, en minúsculas (paris)",
    ),
    ("Create the region", "Créer la région", "Crear la región"),
    (
        "Takes no new instance: {}",
        "Ne prend aucune nouvelle instance : {}",
        "No toma ninguna instancia nueva: {}",
    ),
    ("Ended: {}", "Fin : {}", "Fin: {}"),
    ("Reintegrate", "Réintégrer", "Reintegrar"),
    ("Alerts", "Alertes", "Alertas"),
    ("Incidents", "Incidents", "Incidentes"),
    ("No incident.", "Aucun incident.", "Ningún incidente."),
    ("lasted {}", "a duré {}", "duró {}"),
    ("going on", "en cours", "en curso"),
    ("Notifications", "Notifications", "Notificaciones"),
    (
        "No channel to show: none is configured ([alerts] in the configuration), or this account may not see them.",
        "Aucun canal à montrer : aucun n'est configuré ([alerts] dans la configuration), ou ce compte ne peut pas les voir.",
        "Ningún canal que mostrar: ninguno está configurado ([alerts] en la configuración), o esta cuenta no puede verlos.",
    ),
    ("Sent to: {}", "Envoyées à : {}", "Enviadas a: {}"),
    ("Send a test", "Envoyer un test", "Enviar una prueba"),
    ("sent", "envoyée", "enviada"),
    ("Runtimes", "Runtimes", "Runtimes"),
    (
        "None installed yet: the first build that asks for it installs it.",
        "Aucune version installée pour l'instant : le premier build qui la demande l'installe.",
        "Ninguna versión instalada todavía: el primer build que la pida la instala.",
    ),
    ("Ready: {}", "Prêtes : {}", "Listas: {}"),
    (
        "Not installed by HOSTRIX any more.",
        "N'est plus installé par HOSTRIX.",
        "HOSTRIX ya no lo instala.",
    ),
    (
        "Taken from the server or from a container: {}",
        "Pris sur le serveur ou dans un conteneur : {}",
        "Tomados del servidor o de un contenedor: {}",
    ),
    (
        "The database of HOSTRIX, inside hostrixd: nothing else to run.",
        "La base de données de HOSTRIX, dans hostrixd : rien d'autre à faire tourner.",
        "La base de datos de HOSTRIX, dentro de hostrixd: nada más que ejecutar.",
    ),
    (
        "{} table(s) · {} MiB",
        "{} table(s) · {} Mio",
        "{} tabla(s) · {} MiB",
    ),
    (
        "Encrypted at rest",
        "Chiffrée au repos",
        "Cifrada en reposo",
    ),
    ("Not encrypted", "Non chiffrée", "Sin cifrar"),
    (
        "Checked at start",
        "Vérifié au démarrage",
        "Comprobado al arrancar",
    ),
    (
        "Nothing was checked.",
        "Rien n'a été vérifié.",
        "Nada fue comprobado.",
    ),
    ("Backup", "Sauvegarde", "Copia de seguridad"),
    (
        "No backup destination is configured ([backups] in the configuration).",
        "Aucune destination de sauvegarde n'est configurée ([backups] dans la configuration).",
        "Ningún destino de copia está configurado ([backups] en la configuración).",
    ),
    (
        "Everything reached it at {}",
        "Tout y est arrivé le {}",
        "Todo llegó allí el {}",
    ),
    (
        "Nothing reached it yet.",
        "Rien n'y est encore arrivé.",
        "Nada ha llegado allí todavía.",
    ),
    (
        "Restored from it at this start.",
        "Restaurée depuis elle à ce démarrage.",
        "Restaurada desde ella en este arranque.",
    ),
    (
        "Search the logs",
        "Chercher dans les journaux",
        "Buscar en los registros",
    ),
    ("Search", "Chercher", "Buscar"),
    ("Live", "En direct", "En directo"),
    ("Nothing yet.", "Rien pour l'instant.", "Nada todavía."),
    ("Last hour", "Dernière heure", "Última hora"),
    ("Last 7 days", "7 derniers jours", "Últimos 7 días"),
    (
        "Nothing kept yet.",
        "Rien de gardé pour l'instant.",
        "Nada guardado todavía.",
    ),
    ("CPU, by day", "CPU, par jour", "CPU, por día"),
    ("Memory, by day", "Mémoire, par jour", "Memoria, por día"),
    ("Requests", "Requêtes", "Peticiones"),
    (
        "No request came for it yet.",
        "Aucune requête n'est encore arrivée pour elle.",
        "Todavía no llegó ninguna petición para ella.",
    ),
    (
        "Answered within: half {} · 95 % {} · 99 % {}",
        "Répondu en : la moitié {} · 95 % {} · 99 % {}",
        "Respondido en: la mitad {} · 95 % {} · 99 % {}",
    ),
    (
        "Now: {} under way · {} upgraded connection(s)",
        "Maintenant : {} en cours · {} connexion(s) WebSocket",
        "Ahora: {} en curso · {} conexión(es) WebSocket",
    ),
    (
        "Requests per second",
        "Requêtes par seconde",
        "Peticiones por segundo",
    ),
    (
        "Failed, in percent",
        "En échec, en pourcentage",
        "Fallidas, en porcentaje",
    ),
    (
        "Nothing runs: nothing to measure.",
        "Rien ne tourne : rien à mesurer.",
        "Nada se ejecuta: nada que medir.",
    ),
    (
        "{} instance(s) · CPU {} % · memory {} · volumes {}",
        "{} instance(s) · CPU {} % · mémoire {} · volumes {}",
        "{} instancia(s) · CPU {} % · memoria {} · volúmenes {}",
    ),
    (
        "Network: in {}/s, out {}/s",
        "Réseau : entrant {}/s, sortant {}/s",
        "Red: entrante {}/s, saliente {}/s",
    ),
    ("CPU", "CPU", "CPU"),
    ("Memory", "Mémoire", "Memoria"),
    ("Add", "Ajouter", "Añadir"),
    (
        "No domain yet.",
        "Aucun domaine pour l'instant.",
        "Ningún dominio todavía.",
    ),
    ("points here", "pointe ici", "apunta aquí"),
    ("HTTPS until {}", "HTTPS jusqu'au {}", "HTTPS hasta el {}"),
    (
        "certificate coming",
        "certificat en cours",
        "certificado en camino",
    ),
    (
        "certificate failed",
        "certificat en échec",
        "certificado fallido",
    ),
    ("no certificate", "pas de certificat", "sin certificado"),
    ("Check the DNS", "Vérifier le DNS", "Comprobar el DNS"),
    ("Remove", "Retirer", "Quitar"),
    (
        "Values never come back: set a new one to change it. A secret goes to the instances; the API gives it to the builds.",
        "Les valeurs ne reviennent jamais : définissez-en une nouvelle pour la changer. Un secret va aux instances ; l'API le donne aux builds.",
        "Los valores nunca vuelven: defina uno nuevo para cambiarlo. Un secreto va a las instancias; la API lo da a los builds.",
    ),
    (
        "NAME (like API_TOKEN)",
        "NOM (comme API_TOKEN)",
        "NOMBRE (como API_TOKEN)",
    ),
    ("value", "valeur", "valor"),
    ("Set", "Définir", "Definir"),
    (
        "No secret yet.",
        "Aucun secret pour l'instant.",
        "Ningún secreto todavía.",
    ),
    (
        "revoked: set it again",
        "révoqué : définissez-le à nouveau",
        "revocado: defínalo de nuevo",
    ),
    ("Delete", "Supprimer", "Eliminar"),
    (
        "CPU {} % · load {} {} {}",
        "CPU {} % · charge {} {} {}",
        "CPU {} % · carga {} {} {}",
    ),
    ("Memory {} of {}", "Mémoire {} sur {}", "Memoria {} de {}"),
    ("Disk {} of {}", "Disque {} sur {}", "Disco {} de {}"),
    ("CPU, last hour", "CPU, dernière heure", "CPU, última hora"),
    (
        "Memory, last hour",
        "Mémoire, dernière heure",
        "Memoria, última hora",
    ),
    ("Users", "Utilisateurs", "Usuarios"),
    ("A new user", "Un nouvel utilisateur", "Un nuevo usuario"),
    ("e-mail", "e-mail", "correo"),
    ("name", "nom", "nombre"),
    (
        "first password (12 characters or more)",
        "premier mot de passe (12 caractères ou plus)",
        "primera contraseña (12 caracteres o más)",
    ),
    ("guest", "invité", "invitado"),
    ("viewer", "lecteur", "lector"),
    ("billing", "facturation", "facturación"),
    ("developer", "développeur", "desarrollador"),
    ("operator", "opérateur", "operador"),
    ("security", "sécurité", "seguridad"),
    ("admin", "administrateur", "administrador"),
    ("Create", "Créer", "Crear"),
    (
        "Sign in to open {}.",
        "Connectez-vous pour ouvrir {}.",
        "Inicie sesión para abrir {}.",
    ),
    (
        "Keys of the server",
        "Clés du serveur",
        "Claves del servidor",
    ),
    (
        "By their fingerprints. Replacing one stops nothing and changes no secret.",
        "Par leurs empreintes. En remplacer une n'arrête rien et ne change aucun secret.",
        "Por sus huellas. Reemplazar una no detiene nada ni cambia ningún secreto.",
    ),
    ("The secrets", "Les secrets", "Los secretos"),
    (
        "Who enters the applications",
        "Qui entre dans les applications",
        "Quién entra en las aplicaciones",
    ),
    (
        "The database of HOSTRIX",
        "La base de données de HOSTRIX",
        "La base de datos de HOSTRIX",
    ),
    ("The backups", "Les sauvegardes", "Las copias de seguridad"),
    (
        "The nodes and the regions",
        "Les nœuds et les régions",
        "Los nodos y las regiones",
    ),
    ("Awaited: {}", "Attendus : {}", "Esperados: {}"),
    ("since {}", "depuis le {}", "desde el {}"),
    ("Replace", "Remplacer", "Reemplazar"),
    ("Programs", "Programmes", "Programas"),
    (
        "A program acts by itself, with keys of its own: a CI, a script.",
        "Un programme agit seul, avec ses propres clés : une CI, un script.",
        "Un programa actúa solo, con sus propias claves: una CI, un script.",
    ),
    (
        "The key, shown only now:",
        "La clé, montrée seulement maintenant :",
        "La clave, mostrada solo ahora:",
    ),
    (
        "Last used on {}",
        "Dernière utilisation le {}",
        "Usado por última vez el {}",
    ),
    ("Never used", "Jamais utilisé", "Nunca usado"),
    ("ends on {}", "finit le {}", "termina el {}"),
    (
        "Without a key: {} of {}",
        "Sans clé : {} chez {}",
        "Sin clave: {} de {}",
    ),
    ("New key", "Nouvelle clé", "Nueva clave"),
    (
        "Let it act again",
        "Le laisser agir de nouveau",
        "Dejarlo actuar de nuevo",
    ),
    ("Stop it", "L'arrêter", "Detenerlo"),
    (
        "a new program: ci",
        "un nouveau programme : ci",
        "un nuevo programa: ci",
    ),
    ("no role yet", "pas encore de rôle", "sin rol todavía"),
    (
        "Create the program",
        "Créer le programme",
        "Crear el programa",
    ),
    ("Rules of access", "Règles d'accès", "Reglas de acceso"),
    (
        "What is asked beside a role: from where, at which hours, with a second factor.",
        "Ce qui est demandé en plus d'un rôle : d'où, à quelles heures, avec un second facteur.",
        "Lo que se pide además de un rol: desde dónde, a qué horas, con un segundo factor.",
    ),
    (
        "what is not there any more",
        "ce qui n'existe plus",
        "lo que ya no existe",
    ),
    (
        "everyone, for everything",
        "tout le monde, pour tout",
        "todos, para todo",
    ),
    ("everyone", "tout le monde", "todos"),
    ("only from {}", "seulement depuis {}", "solo desde {}"),
    (
        "with a second factor",
        "avec un second facteur",
        "con un segundo factor",
    ),
    (
        "signed in less than {} minutes ago",
        "connecté depuis moins de {} minutes",
        "con sesión iniciada hace menos de {} minutos",
    ),
    ("Stop the rule", "Suspendre la règle", "Suspender la regla"),
    (
        "Put it in force",
        "La mettre en vigueur",
        "Ponerla en vigor",
    ),
    (
        "a new rule: office",
        "une nouvelle règle : bureau",
        "una nueva regla: oficina",
    ),
    (
        "from these networks: 203.0.113.0/24",
        "depuis ces réseaux : 203.0.113.0/24",
        "desde estas redes: 203.0.113.0/24",
    ),
    ("Write the rule", "Écrire la règle", "Escribir la regla"),
    ("Server", "Serveur", "Servidor"),
    ("Application", "Application", "Aplicación"),
    ("Node", "Nœud", "Nodo"),
    ("Page", "Page", "Página"),
    (
        "Sign in, then connect GitHub again.",
        "Connectez-vous, puis reliez GitHub à nouveau.",
        "Inicie sesión y vuelva a conectar GitHub.",
    ),
    (
        "GitHub is connected. Now choose the repositories HOSTRIX may read.",
        "GitHub est relié. Choisissez maintenant les dépôts que HOSTRIX peut lire.",
        "GitHub está conectado. Ahora elija los repositorios que HOSTRIX puede leer.",
    ),
    (
        "Forgotten here. On GitHub, delete the App in its settings.",
        "Oubliée ici. Sur GitHub, supprimez l'App dans ses réglages.",
        "Olvidada aquí. En GitHub, elimine la App en sus ajustes.",
    ),
    ("Connected", "Relié", "Conectado"),
    (
        "Choose the repositories",
        "Choisir les dépôts",
        "Elegir los repositorios",
    ),
    (
        "Forget it: pushes will no longer deploy",
        "L'oublier : les push ne déploieront plus",
        "Olvidarla: los push ya no desplegarán",
    ),
    ("Forget this App", "Oublier cette App", "Olvidar esta App"),
    (
        "Connect GitHub, and each push deploys. GitHub asks you to name an App and to accept; nothing to copy.",
        "Reliez GitHub, et chaque push déploie. GitHub vous demande de nommer une App et d'accepter ; rien à copier.",
        "Conecte GitHub y cada push despliega. GitHub le pide nombrar una App y aceptar; nada que copiar.",
    ),
    (
        "Organisation on GitHub (empty: your own account)",
        "Organisation sur GitHub (vide : votre propre compte)",
        "Organización en GitHub (vacío: su propia cuenta)",
    ),
    ("Connect GitHub", "Relier GitHub", "Conectar GitHub"),
    (
        "Deploy a repository",
        "Déployer un dépôt",
        "Desplegar un repositorio",
    ),
    (
        "No repository yet: choose them on GitHub.",
        "Aucun dépôt pour l'instant : choisissez-les sur GitHub.",
        "Ningún repositorio todavía: elíjalos en GitHub.",
    ),
    (
        "Search the repositories",
        "Chercher dans les dépôts",
        "Buscar en los repositorios",
    ),
    ("private", "privé", "privado"),
    (
        "{} more: search to find them.",
        "{} de plus : cherchez pour les trouver.",
        "{} más: busque para encontrarlos.",
    ),
    ("Deploy {}", "Déployer {}", "Desplegar {}"),
    (
        "Name of the application",
        "Nom de l'application",
        "Nombre de la aplicación",
    ),
    ("Branch", "Branche", "Rama"),
    (
        "Create and deploy",
        "Créer et déployer",
        "Crear y desplegar",
    ),
    ("Back", "Retour", "Volver"),
    ("Copy", "Copier", "Copiar"),
    ("Create the machine", "Créer la machine", "Crear la máquina"),
    (
        "Create the organisation",
        "Créer l'organisation",
        "Crear la organización",
    ),
    ("GiB of disk", "Gio de disque", "GiB de disco"),
    ("GiB of memory", "Gio de mémoire", "GiB de memoria"),
    (
        "It starts again with it. A disk only grows.",
        "Elle redémarre avec. Un disque ne fait que grandir.",
        "Se reinicia con él. Un disco solo crece.",
    ),
    (
        "Its disk goes with it: only a copy elsewhere stays, for a while.",
        "Son disque disparaît avec elle : seule une copie ailleurs reste, un temps.",
        "Su disco desaparece con ella: solo queda una copia en otro lugar, por un tiempo.",
    ),
    ("Databases", "Bases de données", "Bases de datos"),
    (
        "This server runs no databases.",
        "Ce serveur ne fait tourner aucune base de données.",
        "Este servidor no tiene bases de datos.",
    ),
    (
        "Set enabled = true in [databases] of hostrix.toml, then restart hostrixd.",
        "Mettez enabled = true dans [databases] de hostrix.toml, puis redémarrez hostrixd.",
        "Ponga enabled = true en [databases] de hostrix.toml y reinicie hostrixd.",
    ),
    (
        "Databases belong to an organisation. Make the first one from the page Machines.",
        "Les bases de données appartiennent à une organisation. Créez la première depuis la page Machines.",
        "Las bases de datos pertenecen a una organización. Cree la primera desde la página Máquinas.",
    ),
    (
        "No database yet.",
        "Aucune base de données pour l'instant.",
        "Ninguna base de datos por ahora.",
    ),
    ("it answers", "elle répond", "responde"),
    (
        "{} GiB of memory, {} GiB of disk",
        "{} Gio de mémoire, {} Gio de disque",
        "{} GiB de memoria, {} GiB de disco",
    ),
    ("{} has it, in {}", "{} l'a, dans {}", "{} la tiene, en {}"),
    ("Take it back", "La reprendre", "Recuperarla"),
    (
        "Its data goes with it.",
        "Ses données disparaissent avec elle.",
        "Sus datos desaparecen con ella.",
    ),
    (
        "The application, of the same organisation",
        "L'application, de la même organisation",
        "La aplicación, de la misma organización",
    ),
    (
        "{} program(s) connected",
        "{} programme(s) connecté(s)",
        "{} programa(s) conectado(s)",
    ),
    (
        "It opens everything in it, from the server itself.",
        "Elle ouvre tout ce qu'elle contient, depuis le serveur lui-même.",
        "Abre todo lo que contiene, desde el propio servidor.",
    ),
    (
        "Give it to an application",
        "La donner à une application",
        "Darla a una aplicación",
    ),
    ("Memory, in GiB", "Mémoire, en Gio", "Memoria, en GiB"),
    ("Disk, in GiB", "Disque, en Gio", "Disco, en GiB"),
    ("Address", "Adresse", "Dirección"),
    ("New password", "Nouveau mot de passe", "Nueva contraseña"),
    (
        "New database",
        "Nouvelle base de données",
        "Nueva base de datos",
    ),
    ("Version", "Version", "Versión"),
    (
        "Create the database",
        "Créer la base de données",
        "Crear la base de datos",
    ),
    ("Buckets", "Buckets", "Buckets"),
    (
        "This server has no buckets.",
        "Ce serveur n'a pas de buckets.",
        "Este servidor no tiene buckets.",
    ),
    (
        "Set enabled = true in [objects] of hostrix.toml, then restart hostrixd.",
        "Mettez enabled = true dans [objects] de hostrix.toml, puis redémarrez hostrixd.",
        "Ponga enabled = true en [objects] de hostrix.toml y reinicie hostrixd.",
    ),
    (
        "Buckets belong to an organisation. Make the first one from the page Machines.",
        "Les buckets appartiennent à une organisation. Créez la première depuis la page Machines.",
        "Los buckets pertenecen a una organización. Cree la primera desde la página Máquinas.",
    ),
    (
        "No bucket yet.",
        "Aucun bucket pour l'instant.",
        "Ningún bucket por ahora.",
    ),
    (
        "read by anyone",
        "lu par tout le monde",
        "lo lee cualquiera",
    ),
    ("versions kept", "versions gardées", "versiones guardadas"),
    (
        "nothing removed before {} days",
        "rien de supprimé avant {} jours",
        "nada se elimina antes de {} días",
    ),
    (
        "{} object(s), {} of {} GiB",
        "{} objet(s), {} sur {} Gio",
        "{} objeto(s), {} de {} GiB",
    ),
    (
        "{} is damaged: {}",
        "{} est abîmé : {}",
        "{} está dañado: {}",
    ),
    (
        "It goes away once it is empty.",
        "Il ne disparaît qu'une fois vide.",
        "Solo desaparece una vez vacío.",
    ),
    ("Look inside", "Voir dedans", "Ver dentro"),
    ("Up", "Remonter", "Subir"),
    ("Nothing there.", "Rien ici.", "Nada aquí."),
    ("Link", "Lien", "Enlace"),
    (
        "Whoever has this address reads the object, for an hour.",
        "Qui a cette adresse lit l'objet, pendant une heure.",
        "Quien tenga esta dirección lee el objeto durante una hora.",
    ),
    ("Open", "Ouvrir", "Abrir"),
    ("Before", "Avant", "Antes"),
    ("More", "Suite", "Más"),
    ("New bucket", "Nouveau bucket", "Nuevo bucket"),
    (
        "The most it holds, in GiB",
        "Ce qu'il contient au plus, en Gio",
        "Lo máximo que contiene, en GiB",
    ),
    (
        "Keep what is replaced or deleted, as an older version",
        "Garder ce qui est remplacé ou supprimé, en version antérieure",
        "Guardar lo que se reemplaza o elimina, como versión anterior",
    ),
    (
        "Anyone reads its objects, without a key",
        "Tout le monde lit ses objets, sans clé",
        "Cualquiera lee sus objetos, sin clave",
    ),
    ("Create the bucket", "Créer le bucket", "Crear el bucket"),
    (
        "The keys of the programs",
        "Les clés des programmes",
        "Las claves de los programas",
    ),
    (
        "Its secret is shown this once: copy it now.",
        "Son secret n'est montré que cette fois : copiez-le maintenant.",
        "Su secreto solo se muestra esta vez: cópielo ahora.",
    ),
    ("every bucket", "tous les buckets", "todos los buckets"),
    ("reads and writes", "lit et écrit", "lee y escribe"),
    ("reads", "lit", "lee"),
    ("Revoke", "Révoquer", "Revocar"),
    (
        "What a new key is for",
        "À quoi sert la nouvelle clé",
        "Para qué sirve la nueva clave",
    ),
    (
        "It writes and deletes too",
        "Elle écrit et supprime aussi",
        "También escribe y elimina",
    ),
    ("Create the key", "Créer la clé", "Crear la clave"),
    ("Machines", "Machines", "Máquinas"),
    (
        "Machines belong to an organisation. Make the first one.",
        "Les machines appartiennent à une organisation. Créez la première.",
        "Las máquinas pertenecen a una organización. Cree la primera.",
    ),
    (
        "Name, in lowercase letters",
        "Nom, en minuscules",
        "Nombre, en minúsculas",
    ),
    ("New machine", "Nouvelle machine", "Nueva máquina"),
    (
        "No machine yet.",
        "Aucune machine pour l'instant.",
        "Ninguna máquina por ahora.",
    ),
    (
        "It takes {} % of a processor, {} GiB of memory, {} GiB of disk.",
        "Elle prend {} % d'un processeur, {} Gio de mémoire, {} Gio de disque.",
        "Toma {} % de un procesador, {} GiB de memoria, {} GiB de disco.",
    ),
    ("Close", "Fermer", "Cerrar"),
    ("Usage", "Consommation", "Consumo"),
    ("Console", "Console", "Consola"),
    ("Snapshots", "Snapshots", "Instantáneas"),
    (
        "Take a snapshot",
        "Prendre un snapshot",
        "Tomar una instantánea",
    ),
    ("Its name", "Son nom", "Su nombre"),
    ("Private networks", "Réseaux privés", "Redes privadas"),
    (
        "Let a device in",
        "Faire entrer un appareil",
        "Dejar entrar un dispositivo",
    ),
    (
        "Link another network",
        "Relier un autre réseau",
        "Enlazar otra red",
    ),
    (
        "What the other network says of itself",
        "Ce que l'autre réseau dit de lui",
        "Lo que la otra red dice de sí misma",
    ),
    (
        "What this one says of itself, to be given over there:",
        "Ce que celui-ci dit de lui, à donner là-bas :",
        "Lo que esta dice de sí misma, para darlo allí:",
    ),
    (
        "Shown this once: scan it with WireGuard on the device, or save the file and open it with WireGuard there.",
        "Montré cette seule fois : scannez-le avec WireGuard sur l'appareil, ou enregistrez le fichier et ouvrez-le là-bas avec WireGuard.",
        "Se muestra solo esta vez: escanéelo con WireGuard en el dispositivo, o guarde el archivo y ábralo allí con WireGuard.",
    ),
    (
        "Save the file",
        "Enregistrer le fichier",
        "Guardar el archivo",
    ),
    (
        "{} does not answer.",
        "{} ne répond pas.",
        "{} no responde.",
    ),
    ("Open an entrance", "Ouvrir une entrée", "Abrir una entrada"),
    (
        "Address of the server, and port",
        "Adresse du serveur, et port",
        "Dirección del servidor, y puerto",
    ),
    (
        "Who answers: a machine, or a group (group:web)",
        "Qui répond : une machine, ou un groupe (group:web)",
        "Quién responde: una máquina, o un grupo (group:web)",
    ),
    ("On port", "Sur le port", "En el puerto"),
    (
        "Machines of a network reach each other by name, away from the internet.",
        "Les machines d'un réseau se joignent par leur nom, à l'écart d'internet.",
        "Las máquinas de una red se alcanzan por su nombre, lejos de internet.",
    ),
    ("Take out", "Retirer", "Sacar"),
    ("Which machine?", "Quelle machine ?", "¿Qué máquina?"),
    (
        "Put a machine in it",
        "Y mettre une machine",
        "Meter una máquina",
    ),
    ("Comes in:", "Entre :", "Entra:"),
    (
        "What, then with whom: tcp:443, udp:53 group:web, icmp 10.0.1.0/24",
        "Quoi, puis avec qui : tcp:443, udp:53 group:web, icmp 10.0.1.0/24",
        "Qué, luego con quién: tcp:443, udp:53 group:web, icmp 10.0.1.0/24",
    ),
    (
        "New private network",
        "Nouveau réseau privé",
        "Nueva red privada",
    ),
    ("Its addresses", "Ses adresses", "Sus direcciones"),
    ("Create the network", "Créer le réseau", "Crear la red"),
    ("Disks apart", "Disques à part", "Discos aparte"),
    (
        "A machine has one, then another, without being stopped. A disk outlives its machine.",
        "Une machine en a un, puis une autre, sans être arrêtée. Un disque survit à sa machine.",
        "Una máquina tiene uno, luego otra, sin detenerse. Un disco sobrevive a su máquina.",
    ),
    ("attached", "attaché", "conectado"),
    ("on its own", "seul", "solo"),
    ("{} GiB", "{} Gio", "{} GiB"),
    (
        "What it holds goes with it: only a copy elsewhere stays, for a while.",
        "Ce qu'il contient disparaît avec lui : seule une copie ailleurs reste, un temps.",
        "Lo que contiene desaparece con él: solo queda una copia en otro lugar, por un tiempo.",
    ),
    ("To which machine?", "À quelle machine ?", "¿A qué máquina?"),
    (
        "It only grows, and the file system on it is yours to grow after.",
        "Il ne fait que grandir ; agrandissez ensuite son système de fichiers.",
        "Solo crece; amplíe después su sistema de archivos.",
    ),
    ("Detach", "Détacher", "Desconectar"),
    ("Attach", "Attacher", "Conectar"),
    (
        "Unmount it in its machine before you detach it.",
        "Démontez-le dans sa machine avant de le détacher.",
        "Desmóntelo en su máquina antes de desconectarlo.",
    ),
    ("New disk", "Nouveau disque", "Disco nuevo"),
    ("None for now", "Aucune pour l'instant", "Ninguna por ahora"),
    ("Create the disk", "Créer le disque", "Crear el disco"),
    ("Go back to it", "Y revenir", "Volver a ella"),
    ("Let it go", "L'oublier", "Olvidarla"),
    ("Send the line", "Envoyer la ligne", "Enviar la línea"),
    (
        "A line to type there",
        "Une ligne à y taper",
        "Una línea que escribir allí",
    ),
    (
        "For when SSH does not open it. Sign in with a password the machine knows.",
        "Pour quand SSH ne l'ouvre pas. Connectez-vous avec un mot de passe que la machine connaît.",
        "Para cuando SSH no la abre. Entre con una contraseña que la máquina conozca.",
    ),
    (
        "The disk as it was, kept beside it: to go back, never a backup.",
        "Le disque tel qu'il était, gardé à côté : pour revenir en arrière, jamais une sauvegarde.",
        "El disco tal como estaba, guardado al lado: para volver atrás, nunca una copia de seguridad.",
    ),
    (
        "Back to {}: what its disk holds since is lost.",
        "Retour à {} : ce que son disque contient depuis est perdu.",
        "Volver a {}: lo que su disco contiene desde entonces se pierde.",
    ),
    ("HOSTRIX chooses", "HOSTRIX choisit", "HOSTRIX elige"),
    (
        "Paid for, to this provider, until it is deleted, even stopped.",
        "Payée à cet hébergeur jusqu'à sa suppression, même arrêtée.",
        "Se paga a este proveedor hasta que se elimine, incluso detenida.",
    ),
    ("Where", "Où", "Dónde"),
    ("Processors", "Processeurs", "Procesadores"),
    (
        "Set enabled = true in [compute] of hostrix.toml, then restart hostrixd and hostrix-machines.",
        "Mettez enabled = true dans [compute] de hostrix.toml, puis redémarrez hostrixd et hostrix-machines.",
        "Ponga enabled = true en [compute] de hostrix.toml y reinicie hostrixd y hostrix-machines.",
    ),
    ("Size", "Taille", "Tamaño"),
    ("Start", "Démarrer", "Iniciar"),
    ("Stop", "Arrêter", "Detener"),
    ("System", "Système", "Sistema"),
    (
        "This server makes no virtual machines.",
        "Ce serveur ne crée pas de machines virtuelles.",
        "Este servidor no crea máquinas virtuales.",
    ),
    (
        "Your public SSH key (the content of id_ed25519.pub)",
        "Votre clé SSH publique (le contenu de id_ed25519.pub)",
        "Su clave SSH pública (el contenido de id_ed25519.pub)",
    ),
    ("goes away", "en suppression", "eliminándose"),
    ("on its way", "en route", "en camino"),
    ("runs", "en marche", "en marcha"),
    ("stopped", "arrêtée", "detenida"),
    (
        "{} processor(s), {} GiB of memory, {} GiB of disk",
        "{} processeur(s), {} Gio de mémoire, {} Gio de disque",
        "{} procesador(es), {} GiB de memoria, {} GiB de disco",
    ),
    (
        "{}% from the cache ({})",
        "{} % depuis le cache ({})",
        "{} % desde la caché ({})",
    ),
    (
        "Nothing was asked that may be kept.",
        "Rien de ce qui a été demandé ne peut être gardé.",
        "Nada de lo pedido se puede guardar.",
    ),
    (
        "{} request(s) refused",
        "{} requête(s) refusée(s)",
        "{} petición(es) rechazada(s)",
    ),
    (
        "{} request(s) in the last hour",
        "{} requête(s) dans la dernière heure",
        "{} petición(es) en la última hora",
    ),
    (
        "95% within {} ms",
        "95 % en moins de {} ms",
        "95 % en menos de {} ms",
    ),
    ("{} error(s)", "{} erreur(s)", "{} error(es)"),
    (
        "The cache is empty.",
        "Le cache est vide.",
        "La caché está vacía.",
    ),
    (
        "The cache is not empty yet at {}.",
        "Le cache n'est pas encore vide chez {}.",
        "La caché aún no está vacía en {}.",
    ),
    (
        "Before the application",
        "Devant l'application",
        "Delante de la aplicación",
    ),
    (
        "Its hostrix.toml may give it a cache, limits and answers near its visitors.",
        "Son hostrix.toml peut lui donner un cache, des limites et des réponses près de ses visiteurs.",
        "Su hostrix.toml puede darle una caché, límites y respuestas cerca de sus visitantes.",
    ),
    ("Empty the cache", "Vider le cache", "Vaciar la caché"),
    (
        "Answers the visitors near it",
        "Répond aux visiteurs proches",
        "Responde a los visitantes cercanos",
    ),
    ("up to date", "à jour", "al día"),
    (
        "not up to date yet",
        "pas encore à jour",
        "aún no está al día",
    ),
    ("Executions", "Exécutions", "Ejecuciones"),
    (
        "Asked: refresh to see how it goes.",
        "Demandé : actualisez pour voir où ça en est.",
        "Pedido: actualice para ver cómo va.",
    ),
    (
        "Nothing was called yet.",
        "Rien n'a encore été appelé.",
        "Todavía no se ha llamado nada.",
    ),
    ("tried {} of {}", "essayée {} sur {}", "intentada {} de {}"),
    (
        "Tried again: {} (UTC)",
        "Nouvel essai : {} (UTC)",
        "Nuevo intento: {} (UTC)",
    ),
    ("Details", "Détails", "Detalles"),
    (
        "Nothing calls it by itself: its hostrix.toml may give it queues, triggers and workflows.",
        "Rien ne l'appelle tout seul : son hostrix.toml peut lui donner des files, des déclencheurs et des workflows.",
        "Nada la llama por sí solo: su hostrix.toml puede darle colas, disparadores y flujos.",
    ),
    (
        "Queue {} ({}): {} waiting, {} running",
        "File {} ({}) : {} en attente, {} en cours",
        "Cola {} ({}): {} en espera, {} en curso",
    ),
    ("On {}: {}", "À {} : {}", "Al {}: {}"),
    ("Workflow {}: {}", "Workflow {} : {}", "Flujo {}: {}"),
    ("Sent", "Envoyé", "Enviado"),
    ("Answered", "Répondu", "Respondido"),
    ("Billing", "Facturation", "Facturación"),
    (
        "Bills are those of an organisation. Make the first one from the page Machines.",
        "Les factures sont celles d'une organisation. Créez la première depuis la page Machines.",
        "Las facturas son de una organización. Cree la primera desde la página Máquinas.",
    ),
    (
        "Invoice {} of {} (UTC)",
        "Facture {} du {} (UTC)",
        "Factura {} del {} (UTC)",
    ),
    ("Not closed", "Non clos", "Sin cerrar"),
    (
        "By the end of the month: {} (from {} to {})",
        "D'ici la fin du mois : {} (de {} à {})",
        "Hasta fin de mes: {} (de {} a {})",
    ),
    (
        "No price was set for this month: what is used costs nothing.",
        "Aucun prix n'est fixé pour ce mois : ce qui est consommé ne coûte rien.",
        "Ningún precio fijado para este mes: lo consumido no cuesta nada.",
    ),
    ("What was used", "Ce qui a été consommé", "Lo consumido"),
    ("Plan {}", "Formule {}", "Plan {}"),
    (
        "Included in the plan",
        "Compris dans la formule",
        "Incluido en el plan",
    ),
    ("Discount", "Remise", "Descuento"),
    ("Credit", "Crédit", "Crédito"),
    ("Taxes", "Taxes", "Impuestos"),
    (
        "Save it to print",
        "Enregistrer pour l'imprimer",
        "Guardar para imprimir",
    ),
    (
        "Save it as a table",
        "Enregistrer en tableau",
        "Guardar como tabla",
    ),
    (
        "Thing by thing",
        "Ressource par ressource",
        "Recurso por recurso",
    ),
    ("Budget", "Budget", "Presupuesto"),
    (
        "{} a month: told of at 80 and 100 %",
        "{} par mois : alerte à 80 et 100 %",
        "{} al mes: aviso al 80 y al 100 %",
    ),
    (
        "{} % of it is spent this month",
        "{} % est dépensé ce mois-ci",
        "El {} % está gastado este mes",
    ),
    (
        "This month is going past it",
        "Ce mois-ci va le dépasser",
        "Este mes lo va a superar",
    ),
    (
        "None: nothing is told of.",
        "Aucun : pas d'alerte.",
        "Ninguno: sin avisos.",
    ),
    (
        "A month at most, in {}; empty: none",
        "Par mois au plus, en {} ; vide : aucun",
        "Al mes como máximo, en {}; vacío: ninguno",
    ),
    (
        "{} core-hours · {} GiB-hours of memory · {} GiB-hours of disk",
        "{} heures de cœur · {} Gio-heures de mémoire · {} Gio-heures de disque",
        "{} horas de núcleo · {} GiB-hora de memoria · {} GiB-hora de disco",
    ),
    (
        "{} sent · {} requests",
        "{} envoyés · {} requêtes",
        "{} enviados · {} peticiones",
    ),
    ("Recommendations", "Recommandations", "Recomendaciones"),
    (
        "Nothing is done until someone approves it.",
        "Rien n'est fait tant que personne ne l'approuve.",
        "Nada se hace hasta que alguien lo apruebe.",
    ),
    ("To answer", "À répondre", "Por responder"),
    (
        "With those of before",
        "Avec celles d'avant",
        "Con las de antes",
    ),
    (
        "Nothing is recommended.",
        "Rien n'est recommandé.",
        "No se recomienda nada.",
    ),
    (
        "{} MiB of memory each",
        "{} Mio de mémoire chacune",
        "{} MiB de memoria cada una",
    ),
    (
        "{} thousandths of a CPU each",
        "{} millièmes de processeur chacune",
        "{} milésimas de CPU cada una",
    ),
    ("Runs it with {}", "Tournera avec {}", "Funcionará con {}"),
    (
        "Places its instances again",
        "Place de nouveau ses instances",
        "Vuelve a colocar sus instancias",
    ),
    (
        "Does nothing by itself: you take it up",
        "Ne fait rien de lui-même : vous vous en occupez",
        "No hace nada por sí mismo: usted se encarga",
    ),
    (
        "Your answer was taken",
        "Votre réponse est prise en compte",
        "Su respuesta se ha tenido en cuenta",
    ),
    ("{} % sure", "sûr à {} %", "{} % de certeza"),
    (
        "It may cut what is being answered",
        "Peut couper les requêtes en cours",
        "Puede cortar las peticiones en curso",
    ),
    ("Nothing is cut", "Rien n'est coupé", "No se corta nada"),
    (
        "{} a month, at most",
        "{} par mois, au plus",
        "{} al mes, como máximo",
    ),
    (
        "To go back: {}",
        "Pour revenir en arrière : {}",
        "Para volver atrás: {}",
    ),
    (
        "Answered on {} (UTC)",
        "Répondu le {} (UTC)",
        "Respondido el {} (UTC)",
    ),
    (
        "Your role does not let you answer it.",
        "Votre rôle ne vous permet pas d'y répondre.",
        "Su rol no le permite responder.",
    ),
    ("Approve", "Approuver", "Aprobar"),
    ("Refuse", "Refuser", "Rechazar"),
    (
        "Why (if you want to say it)",
        "Pourquoi (si vous voulez le dire)",
        "Por qué (si quiere decirlo)",
    ),
    ("Yes, approve", "Oui, approuver", "Sí, aprobar"),
    ("Yes, refuse", "Oui, refuser", "Sí, rechazar"),
    ("Month by month", "Mois par mois", "Mes a mes"),
    (
        "Nothing was used yet.",
        "Rien n'a encore été consommé.",
        "Aún no se ha consumido nada.",
    ),
    ("Services", "Services", "Servicios"),
    (
        "Services belong to an organisation. Make the first one from the page Machines.",
        "Les services appartiennent à une organisation. Créez la première depuis la page Machines.",
        "Los servicios pertenecen a una organización. Cree la primera desde la página Máquinas.",
    ),
    (
        "Nothing is installed yet.",
        "Rien n'est encore installé.",
        "Aún no hay nada instalado.",
    ),
    (
        "A project to replace by yours: give its application a repository.",
        "Un projet à remplacer par le vôtre : donnez un dépôt à son application.",
        "Un proyecto que sustituir por el suyo: dé un repositorio a su aplicación.",
    ),
    ("Its application", "Son application", "Su aplicación"),
    (
        "With its data as on {}",
        "Avec ses données du {}",
        "Con sus datos del {}",
    ),
    (
        "What was written since is lost.",
        "Ce qui a été écrit depuis est perdu.",
        "Lo escrito desde entonces se pierde.",
    ),
    (
        "These go away with it:",
        "Partent avec lui :",
        "Se van con él:",
    ),
    ("the volume {}, {}", "le volume {}, {}", "el volumen {}, {}"),
    ("the database {}", "la base {}", "la base {}"),
    (
        "Leave its volumes and its databases",
        "Laisser ses volumes et ses bases",
        "Dejar sus volúmenes y sus bases",
    ),
    ("from {}", "de {}", "de {}"),
    ("To install", "À installer", "Para instalar"),
    ("Install…", "Installer…", "Instalar…"),
    ("Several at once", "Plusieurs d'un coup", "Varios a la vez"),
    (
        "{} could not be read: {}",
        "{} n'a pas pu être lu : {}",
        "{} no se pudo leer: {}",
    ),
    ("Starts from {}", "Part de {}", "Parte de {}"),
    (
        "Runs, to be made: {}",
        "Exécute, pour être fabriqué : {}",
        "Ejecuta, para fabricarse: {}",
    ),
    (
        "Keeps its data in the volume {}",
        "Garde ses données dans le volume {}",
        "Guarda sus datos en el volumen {}",
    ),
    (
        "Has a database of its own: {}",
        "A sa propre base de données : {}",
        "Tiene su propia base de datos: {}",
    ),
    (
        "Has {} MiB of memory",
        "A {} Mio de mémoire",
        "Tiene {} MiB de memoria",
    ),
    (
        "Is called by HOSTRIX by itself",
        "Est appelé par HOSTRIX tout seul",
        "HOSTRIX lo llama por sí solo",
    ),
    (
        "The name of each part begins with this one.",
        "Le nom de chaque partie commence par celui-ci.",
        "El nombre de cada parte empieza por este.",
    ),
    ("Its site", "Son site", "Su sitio"),
    ("First: {}", "D'abord : {}", "Primero: {}"),
    (
        "Its data is copied first. If the new version does not start, the one before stays.",
        "Ses données sont d'abord copiées. Si la nouvelle version ne démarre pas, la précédente reste.",
        "Primero se copian sus datos. Si la nueva versión no arranca, se queda la anterior.",
    ),
    (
        "This organisation has no project yet: make one first.",
        "Cette organisation n'a pas encore de projet : créez-en un d'abord.",
        "Esta organización aún no tiene proyecto: cree uno primero.",
    ),
    ("Project", "Projet", "Proyecto"),
    ("Install", "Installer", "Instalar"),
    ("Update", "Mettre à jour", "Actualizar"),
    (
        "Write it down: it is never shown again.",
        "Notez-le : il n'est plus jamais montré.",
        "Anótelo: no se vuelve a mostrar.",
    ),
    ("its address", "son adresse", "su dirección"),
    ("made by HOSTRIX", "fait par HOSTRIX", "hecho por HOSTRIX"),
    ("to be said", "à dire", "por decir"),
    ("Vulnerabilities", "Vulnérabilités", "Vulnerabilidades"),
    ("Security", "Sécurité", "Seguridad"),
    (
        "This server looks no vulnerability up: its settings say so ([security] vulnerabilities).",
        "Ce serveur ne cherche aucune vulnérabilité : ses réglages le disent ([security] vulnerabilities).",
        "Este servidor no busca ninguna vulnerabilidad: así lo dicen sus ajustes ([security] vulnerabilities).",
    ),
    ("Look up now", "Chercher maintenant", "Buscar ahora"),
    (
        "Nothing runs yet.",
        "Rien ne tourne encore.",
        "Aún no se ejecuta nada.",
    ),
    (
        "Its libraries are read at its next deployment.",
        "Ses bibliothèques seront lues à son prochain déploiement.",
        "Sus bibliotecas se leerán en su próximo despliegue.",
    ),
    (
        "No lock file names its libraries.",
        "Aucun fichier de verrouillage ne nomme ses bibliothèques.",
        "Ningún archivo de bloqueo nombra sus bibliotecas.",
    ),
    (
        "{} libraries, not looked up yet",
        "{} bibliothèques, pas encore vérifiées",
        "{} bibliotecas, aún sin comprobar",
    ),
    (
        "{} libraries, looked up on {}",
        "{} bibliothèques, vérifiées le {}",
        "{} bibliotecas, comprobadas el {}",
    ),
    (
        "No vulnerability is known in them.",
        "Aucune vulnérabilité n'y est connue.",
        "No se conoce ninguna vulnerabilidad en ellas.",
    ),
    ("Fixed in {}", "Corrigée dans {}", "Corregida en {}"),
    (
        "No version fixes it yet",
        "Aucune version ne la corrige encore",
        "Ninguna versión la corrige todavía",
    ),
    (
        "Accepted until {}: {}",
        "Acceptée jusqu'au {} : {}",
        "Aceptada hasta el {}: {}",
    ),
    (
        "No longer accept it",
        "Ne plus l'accepter",
        "Dejar de aceptarla",
    ),
    (
        "Accept it for 90 days",
        "L'accepter pour 90 jours",
        "Aceptarla durante 90 días",
    ),
    (
        "Why it is accepted",
        "Pourquoi elle est acceptée",
        "Por qué se acepta",
    ),
    ("Accept", "Accepter", "Aceptar"),
    (
        "What the installation asks of itself",
        "Ce que l'installation exige d'elle-même",
        "Lo que la instalación se exige",
    ),
    ("A second factor", "Un second facteur", "Un segundo factor"),
    (
        "Keys replaced in time",
        "Clés remplacées à temps",
        "Claves reemplazadas a tiempo",
    ),
    (
        "What runs is backed up",
        "Ce qui tourne est sauvegardé",
        "Lo que se ejecuta está respaldado",
    ),
    (
        "Vulnerabilities fixed in time",
        "Vulnérabilités corrigées à temps",
        "Vulnerabilidades corregidas a tiempo",
    ),
    (
        "The audit log sent outside",
        "Le journal d'audit envoyé ailleurs",
        "El registro de auditoría enviado fuera",
    ),
    ("Another rule", "Une autre règle", "Otra regla"),
    ("followed", "respectée", "cumplida"),
    ("not followed", "non respectée", "no cumplida"),
    (
        "not known of all",
        "pas connue de tous",
        "no conocida de todos",
    ),
    ("Unusual", "Inhabituel", "Inusual"),
    (
        "What people and programs never did before. Nothing was stopped.",
        "Ce que des personnes et des programmes n'avaient jamais fait. Rien n'a été arrêté.",
        "Lo que personas y programas nunca habían hecho. No se detuvo nada.",
    ),
    ("It was expected", "C'était prévu", "Estaba previsto"),
    (
        "Passwords being guessed",
        "Des mots de passe sont essayés",
        "Se están probando contraseñas",
    ),
    (
        "A password perhaps guessed",
        "Un mot de passe peut-être deviné",
        "Una contraseña quizá adivinada",
    ),
    (
        "A sign-in from a new place",
        "Une connexion depuis un nouvel endroit",
        "Una conexión desde un lugar nuevo",
    ),
    (
        "A sign-in at an unusual hour",
        "Une connexion à une heure inhabituelle",
        "Una conexión a una hora inusual",
    ),
    (
        "An account perhaps in other hands",
        "Un compte peut-être en d'autres mains",
        "Una cuenta quizá en otras manos",
    ),
    (
        "Many things removed",
        "Beaucoup de choses supprimées",
        "Muchas cosas eliminadas",
    ),
    (
        "A program does something new",
        "Un programme fait quelque chose de nouveau",
        "Un programa hace algo nuevo",
    ),
    ("Something else", "Autre chose", "Otra cosa"),
    (
        "Security incidents",
        "Incidents de sécurité",
        "Incidentes de seguridad",
    ),
    (
        "Nothing is done until someone allows it.",
        "Rien n'est fait tant que personne ne l'autorise.",
        "No se hace nada hasta que alguien lo autorice.",
    ),
    (
        "An attack: {}% sure",
        "Une attaque : sûr à {} %",
        "Un ataque: seguro al {} %",
    ),
    ("What it was", "Ce que c'était", "Lo que era"),
    ("It is over", "C'est terminé", "Ha terminado"),
    ("Until {}", "Jusqu'au {}", "Hasta el {}"),
    ("Do it", "Le faire", "Hacerlo"),
    ("Do not", "Ne pas le faire", "No hacerlo"),
    ("it was done", "c'est fait", "hecho"),
    ("Give it back", "Le rendre", "Devolverla"),
    (
        "Sign the account out everywhere",
        "Déconnecter le compte partout",
        "Cerrar la sesión de la cuenta en todas partes",
    ),
    (
        "Whoever uses the account signs in again.",
        "Qui utilise le compte se reconnecte.",
        "Quien usa la cuenta vuelve a entrar.",
    ),
    ("Nothing to undo.", "Rien à défaire.", "Nada que deshacer."),
    (
        "Revoke its tokens",
        "Révoquer ses jetons",
        "Revocar sus tokens",
    ),
    (
        "The scripts that use them stop working.",
        "Les scripts qui les utilisent ne marchent plus.",
        "Los scripts que los usan dejan de funcionar.",
    ),
    (
        "It cannot be undone: new tokens are made.",
        "Cela ne se défait pas : de nouveaux jetons sont créés.",
        "No se puede deshacer: se crean tokens nuevos.",
    ),
    (
        "Lock the account",
        "Bloquer le compte",
        "Bloquear la cuenta",
    ),
    (
        "Nobody uses the account, nor its tokens, until it is given back.",
        "Personne n'utilise le compte, ni ses jetons, tant qu'il n'est pas rendu.",
        "Nadie usa la cuenta, ni sus tokens, hasta que se devuelva.",
    ),
    (
        "It can be given back.",
        "Il peut être rendu.",
        "Se puede devolver.",
    ),
];

/// The words the server sends that are shown as they are: states, roles,
/// what was checked.
pub(crate) static WORDS: &[(&str, &str, &str)] = &[
    ("owner", "propriétaire", "propietario"),
    ("ok", "ok", "ok"),
    ("sun", "dim", "dom"),
    ("sat", "sam", "sáb"),
    ("fri", "ven", "vie"),
    ("thu", "jeu", "jue"),
    ("wed", "mer", "mié"),
    ("tue", "mar", "mar"),
    ("mon", "lun", "lun"),
    ("stopped", "arrêté", "detenido"),
    ("retired", "remplacée", "reemplazada"),
    ("next", "suivante", "siguiente"),
    ("service", "programme", "programa"),
    ("token", "jeton", "token"),
    ("session", "session", "sesión"),
    ("warning", "avertissement", "advertencia"),
    ("critical", "critique", "crítico"),
    ("high", "élevée", "alta"),
    ("medium", "moyenne", "media"),
    ("low", "faible", "baja"),
    ("unknown", "inconnue", "desconocida"),
    ("queued", "en attente", "en cola"),
    ("running", "en cours", "en curso"),
    ("succeeded", "réussi", "correcto"),
    ("waiting", "en attente", "en espera"),
    ("copying", "en cours de copie", "copiándose"),
    ("checking", "en cours de relecture", "releyéndose"),
    ("restoring", "en cours de remise", "reponiéndose"),
    ("failed", "en échec", "fallido"),
    ("cancelled", "annulé", "cancelado"),
    ("registered", "enregistré", "registrado"),
    ("online", "en ligne", "en línea"),
    ("lost", "perdu", "perdido"),
    ("connected", "connecté", "conectado"),
    ("alone", "coupé", "aislado"),
    ("refused", "refusé", "rechazado"),
    ("pending", "en préparation", "en preparación"),
    ("active", "active", "activa"),
    ("degraded", "dégradée", "degradada"),
    ("unreachable", "injoignable", "inaccesible"),
    ("draining", "vidée", "vaciada"),
    ("revoked", "révoqué", "revocado"),
    ("drained", "vidé", "vaciado"),
    (
        "back after an incident",
        "de retour après un incident",
        "de vuelta tras un incidente",
    ),
    ("repair", "réparation", "reparación"),
    ("deployment", "déploiement", "despliegue"),
    ("by_itself", "de lui-même", "por sí solo"),
    ("gone", "ce n'est plus là", "ya no está"),
    ("recovery", "reprise", "recuperación"),
    ("encryption", "chiffrement", "cifrado"),
    ("durability", "durabilité", "durabilidad"),
    ("transactions", "transactions", "transacciones"),
    ("integrity", "intégrité", "integridad"),
    ("snapshots", "instantanés", "instantáneas"),
    ("push", "push", "push"),
    ("passed", "réussie", "correcta"),
    ("skipped", "remise à plus tard", "aplazada"),
    ("manual", "manuel", "manual"),
    ("rollback", "retour en arrière", "vuelta atrás"),
    ("asked", "demandée", "pedida"),
    ("queue", "file", "cola"),
    ("event", "événement", "evento"),
    ("schedule", "horaire", "horario"),
    ("workflow", "workflow", "flujo"),
    ("step", "étape", "paso"),
    ("preparing", "en préparation", "en preparación"),
    ("deploying", "en cours de déploiement", "desplegándose"),
    ("saving", "copie des données", "copiando los datos"),
    ("updating", "mise à jour en cours", "actualizándose"),
    ("going_back", "retour en arrière", "volviendo atrás"),
    ("removing", "s'en va", "se va"),
    ("application", "application", "aplicación"),
    ("machine", "machine", "máquina"),
    ("volume", "disque", "disco"),
    ("bucket", "seau", "bucket"),
    ("backups", "sauvegardes", "copias"),
    ("database", "base de données", "base de datos"),
    ("oversized", "trop donné", "dado de más"),
    ("tight", "trop juste", "demasiado justo"),
    ("growth", "va manquer", "va a faltar"),
    ("placement", "mal placé", "mal colocado"),
    ("cost", "coût anormal", "coste anormal"),
    ("recurring", "panne qui revient", "fallo que vuelve"),
    ("unused", "inutilisé", "sin usar"),
    ("capacity", "serveur bientôt plein", "servidor casi lleno"),
    ("open", "à répondre", "por responder"),
    ("applying", "en cours", "en curso"),
    ("done", "fait", "hecho"),
    ("expired", "trop tard", "caducada"),
    ("obsolete", "ne vaut plus", "ya no vale"),
    ("held", "a tenu", "se mantuvo"),
    ("not_held", "n'a pas tenu", "no se mantuvo"),
];
