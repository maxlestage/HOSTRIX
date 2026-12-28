//! # HOSTRIX authentication
//!
//! - **Passwords** are hashed with Argon2id (19 MiB, 2 passes, the OWASP
//!   setting), off the async threads. A sign-in with an unknown address costs
//!   the same time as one with a wrong password, and both get the same answer.
//! - **Sessions** (`hxs_…`) are for the dashboard: they end after 12 hours
//!   without use and after 7 days in any case, at sign-out, and when the
//!   password changes.
//! - **API tokens** (`hxt_…`) are for the CLI and CI jobs: named, shown once,
//!   optionally dated, revocable one by one.
//!
//! - **Brute force** is slowed down: five failed sign-ins of an account, or
//!   twenty from an address, within 15 minutes lock it for a minute, then
//!   two, four… up to an hour ([`throttle`]).
//! - **Two-factor authentication** (TOTP, RFC 6238) is turned on by
//!   scanning a QR code and typing the first code; ten recovery codes, each
//!   usable once, stand in for a lost phone. A code is not accepted twice.
//! - **Devices**: the browser keeps a token (`hxd_…`) that signs nobody in,
//!   but says that a sign-in comes from a device already known. Sessions and
//!   devices are listed, and ended one by one or all together.
//! - **A provider** (OpenID Connect) may say who someone is instead of a
//!   password; the account must exist, and its second factor is still asked
//!   ([`identities`]).
//! - **What protects the account** (its password, its second factor, its
//!   recovery codes) changes only with the password, and a code when
//!   two-factor authentication is on, however open the session: the tries
//!   count as failed sign-ins.
//!
//! Only the SHA-256 of a session or a token is stored: a copy of the database
//! signs nobody in. Sign-ins, sign-outs, password changes and tokens are
//! written in the audit log.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> hostrix_core::HostrixResult<()> {
//! # use std::sync::Arc;
//! # use hostrix_contracts::prelude::*;
//! # use hostrix_database::{Database, DatabaseOptions, migrations, stores::Stores};
//! # let dir = tempfile::tempdir()?;
//! # let db = Database::open(DatabaseOptions::new(dir.path().join("db"), dir.path().join("key")))?;
//! # migrations::migrate(&db).await?;
//! # let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
//! use hostrix_auth::{Auth, SignIn};
//!
//! let auth = Auth::new(stores);
//! auth.bootstrap_owner("max@example.com", "Max", "correct horse battery staple").await?;
//! let session = auth
//!     .sign_in(SignIn::new("max@example.com", "correct horse battery staple"))
//!     .await?;
//! let who = auth.authenticate(session.token.expose()).await?;
//! assert_eq!(who.user.email, "max@example.com");
//! # Ok(()) }
//! ```

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{ApiToken, Device, Role, Session, User};
use hostrix_database::stores::Stores;
use sha2::{Digest, Sha256};

pub mod device;
pub mod identities;
pub mod invitations;
pub mod rules;
pub mod services;
pub mod setup;
pub mod throttle;
pub mod totp;

use hostrix_permissions::Barrier;
use throttle::Throttle;
pub use throttle::{Locked, ThrottleSettings};

/// The start of a session token.
pub const SESSION_PREFIX: &str = "hxs_";
/// The start of the token of a device.
pub const DEVICE_PREFIX: &str = "hxd_";
/// The start of an API token.
pub const TOKEN_PREFIX: &str = "hxt_";

/// The shortest password accepted.
pub const MIN_PASSWORD_CHARS: usize = 12;
/// The longest password accepted (Argon2 hashes any length; this bounds the work).
pub const MAX_PASSWORD_BYTES: usize = 1024;

/// The answer to every failed sign-in: it does not say which part was wrong.
const WRONG_CREDENTIALS: &str = "wrong e-mail address or password";

/// The answer to a right password without the code of an account with
/// two-factor authentication: ask for the code and send both again.
pub const TOTP_REQUIRED: &str =
    "a code from the authenticator app, or a recovery code, is required";

/// The answer to a wrong or reused two-factor code.
pub const WRONG_CODE: &str = "wrong code";

/// Recovery codes given at once.
pub const RECOVERY_CODES: usize = 10;

/// How long sessions last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthSettings {
    /// A session not used for this long ends.
    pub session_idle: Duration,
    /// A session ends after this long, used or not.
    pub session_max: Duration,
}

impl Default for AuthSettings {
    fn default() -> Self {
        Self {
            session_idle: Duration::from_secs(12 * 3600),
            session_max: Duration::from_secs(7 * 24 * 3600),
        }
    }
}

/// How someone proved who they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credential {
    /// A session of the dashboard.
    Session(SessionId),
    /// An API token.
    Token(ApiTokenId),
}

/// Who is making a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Principal {
    /// The user.
    pub user: User,
    /// With what.
    pub via: Credential,
    /// Since when they are signed in, for a session.
    pub since: Option<DateTime<Utc>>,
    /// Whether it is a program: a service account.
    pub service: bool,
    /// What this request may not do, whatever the roles of the user.
    pub barriers: Vec<Barrier>,
}

/// A new session: the token goes to the browser (in a cookie), once.
#[derive(Debug, Clone)]
pub struct NewSession {
    /// The token, shown only now.
    pub token: Secret<String>,
    /// The session.
    pub session: Session,
    /// The token of the device, for it to keep, when it was not known.
    pub device: Option<Secret<String>>,
    /// Whether it is another device than those the user already had: worth
    /// telling them.
    pub new_device: Option<Device>,
}

/// An open session, as its user sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenSession {
    /// The session.
    pub session: Session,
    /// The device it began on.
    pub device: Option<DeviceId>,
}

/// What proves that whoever holds an open session is still its user.
#[derive(Debug, Clone)]
pub struct Proof {
    /// The password.
    pub password: Secret<String>,
    /// A two-factor or recovery code, when two-factor authentication is on.
    pub code: Option<Secret<String>>,
}

impl Proof {
    /// With the password alone.
    pub fn new(password: impl Into<String>) -> Self {
        Proof {
            password: Secret::new(password.into()),
            code: None,
        }
    }

    /// And a code.
    pub fn code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(Secret::new(code.into()));
        self
    }
}

/// A new API token: the token is shown to its owner, once.
#[derive(Debug, Clone)]
pub struct NewToken {
    /// The token, shown only now.
    pub token: Secret<String>,
    /// The token as stored.
    pub record: ApiToken,
}

/// A sign-in attempt.
#[derive(Debug, Clone)]
pub struct SignIn {
    /// The e-mail address.
    pub email: String,
    /// The password.
    pub password: Secret<String>,
    /// The address of the request.
    pub ip: Option<String>,
    /// The browser.
    pub user_agent: Option<String>,
    /// The two-factor code (6 digits) or a recovery code, when the account has two-factor authentication.
    pub code: Option<Secret<String>>,
    /// The token the device was given, if it kept one.
    pub device: Option<Secret<String>>,
}

impl SignIn {
    /// A sign-in with an e-mail address and a password.
    pub fn new(email: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            email: email.into(),
            password: Secret::new(password.into()),
            ip: None,
            user_agent: None,
            code: None,
            device: None,
        }
    }

    /// With a two-factor or recovery code.
    pub fn code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(Secret::new(code.into()));
        self
    }
}

/// The longest description of a browser kept.
const MAX_USER_AGENT: usize = 300;

/// The start of two-factor authentication: the secret to put in the
/// authenticator app, as text and as an `otpauth://` link (QR code).
#[derive(Debug, Clone)]
pub struct TotpSetup {
    /// The secret, in base32.
    pub secret: Secret<String>,
    /// The `otpauth://` link.
    pub uri: Secret<String>,
}

// ----- passwords ---------------------------------------------------------------

/// Whether a password may be used: 12 characters or more, at most 1 KiB, not
/// the e-mail address, not one character repeated.
pub fn check_password(password: &str, email: &str) -> HostrixResult<()> {
    let chars = password.chars().count();
    if chars < MIN_PASSWORD_CHARS {
        return Err(HostrixError::invalid(format!(
            "the password needs {MIN_PASSWORD_CHARS} characters or more (a sentence works well)"
        )));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(HostrixError::invalid(
            "the password is longer than 1024 bytes",
        ));
    }
    if password.trim().eq_ignore_ascii_case(email.trim()) {
        return Err(HostrixError::invalid(
            "the password cannot be the e-mail address",
        ));
    }
    let mut distinct: Vec<char> = password.chars().collect();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct.len() < 4 {
        return Err(HostrixError::invalid(
            "the password repeats too few characters",
        ));
    }
    Ok(())
}

/// The Argon2id hash of a password (a PHC string), computed off the async threads.
pub async fn hash_password(password: &str) -> HostrixResult<String> {
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(HostrixError::invalid(
            "the password is longer than 1024 bytes",
        ));
    }
    let password = password.to_owned();
    tokio::task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|hash| hash.to_string())
            .map_err(|e| HostrixError::other(format!("hashing a password: {e}")))
    })
    .await
    .map_err(|e| HostrixError::other(format!("hashing a password: {e}")))?
}

/// Whether `password` matches `hash`, computed off the async threads. A hash
/// that cannot be read matches nothing.
pub async fn verify_password(password: &str, hash: &str) -> bool {
    if password.len() > MAX_PASSWORD_BYTES {
        return false;
    }
    let (password, hash) = (password.to_owned(), hash.to_owned());
    tokio::task::spawn_blocking(move || {
        Argon2::default()
            .verify_password(password.as_bytes(), hash.as_str())
            .is_ok()
    })
    .await
    .unwrap_or(false)
}

/// A hash to check against when the user does not exist, so that it takes
/// the same time as a wrong password.
async fn decoy_hash() -> &'static str {
    static DECOY: OnceLock<String> = OnceLock::new();
    if let Some(hash) = DECOY.get() {
        return hash;
    }
    let made = match random_hex(16) {
        Ok(password) => hash_password(&password).await.unwrap_or_default(),
        Err(_) => String::new(),
    };
    DECOY.get_or_init(|| made)
}

// ----- tokens ---------------------------------------------------------------

fn random_hex(bytes: usize) -> HostrixResult<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf)
        .map_err(|e| HostrixError::Unavailable(format!("no randomness from the system: {e}")))?;
    Ok(hex(&buf))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A new token: the prefix, then 256 random bits in hexadecimal.
pub fn new_token(prefix: &str) -> HostrixResult<String> {
    Ok(format!("{prefix}{}", random_hex(32)?))
}

/// The SHA-256 of a token, as stored.
pub fn token_hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn looks_like(token: &str, prefix: &str) -> bool {
    token.len() == prefix.len() + 64
        && token.starts_with(prefix)
        && token[prefix.len()..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn chrono_duration(d: Duration) -> chrono::Duration {
    chrono::Duration::from_std(d).unwrap_or(chrono::Duration::MAX)
}

fn unauthenticated(why: &str) -> HostrixError {
    HostrixError::Unauthenticated(why.to_string())
}

// ----- the service ---------------------------------------------------------------

/// A recovery code: 10 base32 characters (50 bits), as `abcde-fghij`.
fn new_recovery_code() -> HostrixResult<String> {
    let mut buf = [0u8; 7];
    getrandom::fill(&mut buf)
        .map_err(|e| HostrixError::Unavailable(format!("no randomness from the system: {e}")))?;
    let text: String = totp::base32_encode(&buf)
        .to_lowercase()
        .chars()
        .take(10)
        .collect();
    Ok(format!("{}-{}", &text[..5], &text[5..]))
}

/// The hash of a recovery code, whatever its case, spaces and dash.
fn recovery_hash(code: &str) -> String {
    let normal: String = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    token_hash(&normal)
}

/// Accounts, sessions and tokens.
#[derive(Debug, Clone)]
pub struct Auth {
    stores: Stores,
    settings: AuthSettings,
    /// The last two-factor step accepted per user: a code is not used twice.
    last_steps: Arc<Mutex<HashMap<UserId, i64>>>,
    /// The failed sign-ins.
    throttle: Throttle,
}

impl Auth {
    /// Over `stores`, with the default durations.
    pub fn new(stores: Stores) -> Self {
        Self::with_settings(stores, AuthSettings::default())
    }

    /// Over `stores`, with these durations.
    pub fn with_settings(stores: Stores, settings: AuthSettings) -> Self {
        Self {
            stores,
            settings,
            last_steps: Arc::default(),
            throttle: Throttle::default(),
        }
    }

    /// With these limits of failed sign-ins.
    pub fn throttled(mut self, limits: ThrottleSettings) -> Self {
        self.throttle = Throttle::new(limits);
        self
    }

    /// Whether a sign-in of `email` from `ip` must wait now, and how long.
    pub fn locked(&self, email: &str, ip: Option<&str>) -> Option<Locked> {
        self.throttle.locked(email, ip, self.now())
    }

    /// Counts a failed sign-in, and writes the lock it starts in the audit log.
    async fn sign_in_failed(&self, attempt: &SignIn) {
        let whom = self.counted(attempt).await;
        if let Some(lock) = self
            .throttle
            .failed(&whom, attempt.ip.as_deref(), self.now())
        {
            let (what, secs) = match lock {
                Locked::Account(d) => ("account", d.as_secs()),
                Locked::Address(d) => ("address", d.as_secs()),
            };
            let mut entry = NewEntry::new(Actor::System("auth".into()), "user.sign_in_locked")
                .target(attempt.email.trim().to_lowercase())
                .details(serde_json::json!({ "locked": what, "seconds": secs }));
            if let Some(ip) = &attempt.ip {
                entry = entry.ip(ip.clone());
            }
            self.audit(entry).await;
        }
    }

    /// The stores.
    pub fn stores(&self) -> &Stores {
        &self.stores
    }

    fn now(&self) -> DateTime<Utc> {
        self.stores.now()
    }

    async fn audit(&self, entry: NewEntry) {
        if let Err(e) = self.stores.audit().record(entry).await {
            tracing::error!(error = %e, "could not write the audit log");
        }
    }

    /// Creates a user with a password.
    pub async fn create_user(
        &self,
        email: &str,
        name: &str,
        role: Role,
        password: &str,
    ) -> HostrixResult<User> {
        if services::of_services(email) {
            return Err(HostrixError::invalid(
                "the addresses of this domain are those of the service accounts",
            ));
        }
        check_password(password, email)?;
        let hash = hash_password(password).await?;
        self.stores.users().create(email, name, role, hash).await
    }

    /// Creates the first user, the owner. Refused once a user exists.
    pub async fn bootstrap_owner(
        &self,
        email: &str,
        name: &str,
        password: &str,
    ) -> HostrixResult<User> {
        if !self.stores.users().list().await?.is_empty() {
            return Err(HostrixError::Conflict(
                "HOSTRIX already has users: the owner is made only once".into(),
            ));
        }
        let user = self.create_user(email, name, Role::Owner, password).await?;
        self.audit(
            NewEntry::new(Actor::User(user.id), "user.bootstrap").target(user.email.clone()),
        )
        .await;
        Ok(user)
    }

    /// Checks an e-mail address and a password, and opens a session.
    pub async fn sign_in(&self, attempt: SignIn) -> HostrixResult<NewSession> {
        let _trying = self.check_lock(&attempt).await?;
        let user = match self.stores.users().by_email(&attempt.email).await {
            Ok(user) => Some(user),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidInput) => None,
            Err(e) => return Err(e),
        };
        let hash = user
            .as_ref()
            .map_or(decoy_hash().await, |u| u.password_hash.as_str());
        let matches = verify_password(attempt.password.expose(), hash).await;
        let user = match user {
            Some(user) if matches && !user.disabled => user,
            other => {
                let mut entry = NewEntry::new(
                    other
                        .as_ref()
                        .map_or_else(|| Actor::System("auth".into()), |u| Actor::User(u.id)),
                    "user.sign_in_failed",
                )
                .target(attempt.email.trim().to_lowercase());
                if let Some(ip) = &attempt.ip {
                    entry = entry.ip(ip.clone());
                }
                self.audit(entry).await;
                self.sign_in_failed(&attempt).await;
                return Err(unauthenticated(WRONG_CREDENTIALS));
            }
        };
        self.check_code(&user, &attempt).await?;
        self.open(&user, attempt, "password").await
    }

    /// Under what the failures of `attempt` count: its account; or its device,
    /// when the account signed in with it before. Who guesses the password of
    /// someone from elsewhere does not keep them out.
    async fn counted(&self, attempt: &SignIn) -> String {
        let of_account = attempt.email.trim().to_lowercase();
        let Some(token) = &attempt.device else {
            return of_account;
        };
        if !looks_like(token.expose(), DEVICE_PREFIX) {
            return of_account;
        }
        let hash = token_hash(token.expose());
        let known = self.stores.devices().by_hash(&hash).await;
        let Ok(Some(device)) = known.map(|d| d.filter(|d| d.revoked_at.is_none())) else {
            return of_account;
        };
        match self.stores.users().get(device.user).await {
            Ok(user) if user.email == of_account => format!("{of_account} on {}", device.id),
            _ => of_account,
        }
    }

    /// Refuses `attempt` while its account or its address is locked; until
    /// what is given back goes, it counts among those being tried.
    async fn check_lock(&self, attempt: &SignIn) -> HostrixResult<throttle::Trying> {
        let whom = self.counted(attempt).await;
        let begun = self
            .throttle
            .begin(&whom, attempt.ip.as_deref(), self.now());
        let lock = match begun {
            Ok(trying) => return Ok(trying),
            Err(lock) => lock,
        };
        let whom = match lock {
            Locked::Account(_) => "this account",
            Locked::Address(_) => "this address",
        };
        Err(HostrixError::LimitExceeded(format!(
            "too many failed sign-ins for {whom}: try again in {} s",
            lock.retry_after().as_secs()
        )))
    }

    /// Checks the code of `attempt`, when `user` has a second factor.
    async fn check_code(&self, user: &User, attempt: &SignIn) -> HostrixResult<()> {
        let Some(secret) = &user.totp_secret else {
            return Ok(());
        };
        let Some(code) = &attempt.code else {
            return Err(unauthenticated(TOTP_REQUIRED));
        };
        if self.second_factor(user, secret, code.expose()).await? {
            return Ok(());
        }
        let mut entry = NewEntry::new(Actor::User(user.id), "user.sign_in_failed")
            .target(user.email.clone())
            .details(serde_json::json!({ "reason": "second factor" }));
        if let Some(ip) = &attempt.ip {
            entry = entry.ip(ip.clone());
        }
        self.audit(entry).await;
        self.sign_in_failed(attempt).await;
        Err(unauthenticated(WRONG_CODE))
    }

    /// Opens a session for `user`, who proved who they are `with` that.
    async fn open(
        &self,
        user: &User,
        mut attempt: SignIn,
        with: &str,
    ) -> HostrixResult<NewSession> {
        if self.stores.services().get(user.id).await?.is_some() {
            return Err(unauthenticated(
                "this is a service account: it signs its requests with a key",
            ));
        }
        attempt.user_agent = attempt
            .user_agent
            .map(|agent| agent.chars().take(MAX_USER_AGENT).collect());
        self.throttle.succeeded(&self.counted(&attempt).await);
        let token = new_token(SESSION_PREFIX)?;
        let now = self.now();
        let session = Session {
            id: SessionId::new(),
            user: user.id,
            token_hash: token_hash(&token),
            created_at: now,
            last_seen_at: now,
            expires_at: now
                + chrono_duration(self.settings.session_idle.min(self.settings.session_max)),
            ip: attempt.ip.clone(),
            user_agent: attempt.user_agent.clone(),
            revoked_at: None,
        };
        self.stores.sessions().create(&session).await?;
        let (device, given, new_device) = self.device_of(user, &attempt).await?;
        self.stores.devices().link(session.id, device.id).await?;
        let mut entry = NewEntry::new(Actor::User(user.id), "user.sign_in")
            .target(session.id.to_string())
            .details(serde_json::json!({
                "with": with, "device": device.name, "new_device": new_device,
            }));
        if let Some(ip) = attempt.ip {
            entry = entry.ip(ip);
        }
        self.audit(entry).await;
        Ok(NewSession {
            token: Secret::new(token),
            session,
            device: given,
            new_device: new_device.then_some(device),
        })
    }

    /// The device `attempt` comes from: the one of the token it kept, when
    /// it is of `user` and not revoked; else a new one, with the token to
    /// give it, and whether the user had others before.
    async fn device_of(
        &self,
        user: &User,
        attempt: &SignIn,
    ) -> HostrixResult<(Device, Option<Secret<String>>, bool)> {
        let now = self.now();
        let known = match &attempt.device {
            Some(token) if looks_like(token.expose(), DEVICE_PREFIX) => {
                self.stores
                    .devices()
                    .by_hash(&token_hash(token.expose()))
                    .await?
            }
            _ => None,
        };
        if let Some(mut device) = known.filter(|d| d.user == user.id && d.revoked_at.is_none()) {
            device.last_seen_at = now;
            device.last_ip = attempt.ip.clone();
            // Its browser was updated, or replaced.
            device.name = device::name(attempt.user_agent.as_deref());
            self.stores.devices().save(&device).await?;
            return Ok((device, None, false));
        }
        // The very first device of an account surprises nobody.
        let had_others = !self.stores.devices().of_user(user.id).await?.is_empty();
        let token = new_token(DEVICE_PREFIX)?;
        let device = Device {
            id: DeviceId::new(),
            user: user.id,
            token_hash: token_hash(&token),
            name: device::name(attempt.user_agent.as_deref()),
            created_at: now,
            last_seen_at: now,
            last_ip: attempt.ip.clone(),
            revoked_at: None,
        };
        self.stores.devices().create(&device).await?;
        Ok((device, Some(Secret::new(token)), had_others))
    }

    /// Checks that whoever asks is `user`, beyond their session: their
    /// password, and a code when two-factor authentication is on. A failure
    /// counts as a failed sign-in.
    async fn prove(&self, user: &User, proof: &Proof) -> HostrixResult<()> {
        let _trying = self
            .throttle
            .begin(&user.email, None, self.now())
            .map_err(|lock| {
                HostrixError::LimitExceeded(format!(
                    "too many failed tries for this account: try again in {} s",
                    lock.retry_after().as_secs()
                ))
            })?;
        let wrong = if !verify_password(proof.password.expose(), &user.password_hash).await {
            Some("the current password is wrong")
        } else if let Some(secret) = &user.totp_secret {
            match &proof.code {
                None => return Err(unauthenticated(TOTP_REQUIRED)),
                Some(code) if !self.second_factor(user, secret, code.expose()).await? => {
                    Some(WRONG_CODE)
                }
                Some(_) => None,
            }
        } else {
            None
        };
        if let Some(why) = wrong {
            self.audit(
                NewEntry::new(Actor::User(user.id), "user.proof_failed").target(user.email.clone()),
            )
            .await;
            self.sign_in_failed(&SignIn::new(user.email.clone(), ""))
                .await;
            return Err(unauthenticated(why));
        }
        self.throttle.succeeded(&user.email);
        Ok(())
    }

    /// The open sessions of `user`, the newest first.
    pub async fn sessions(&self, user: UserId) -> HostrixResult<Vec<OpenSession>> {
        let sessions = self.stores.sessions().active(user).await?;
        let ids: Vec<SessionId> = sessions.iter().map(|s| s.id).collect();
        let devices = self.stores.devices().of_sessions(&ids).await?;
        Ok(sessions
            .into_iter()
            .map(|session| OpenSession {
                device: devices.get(&session.id).copied(),
                session,
            })
            .collect())
    }

    /// Ends the session `id` of `user`.
    pub async fn end_session(&self, user: UserId, id: SessionId) -> HostrixResult<()> {
        // Another's is not said to exist.
        let session = self
            .stores
            .sessions()
            .get(id)
            .await
            .ok()
            .filter(|s| s.user == user && s.revoked_at.is_none())
            .ok_or_else(|| HostrixError::not_found("session", id))?;
        self.stores.sessions().revoke(session.id).await?;
        self.audit(
            NewEntry::new(Actor::User(user), "user.session_end").target(session.id.to_string()),
        )
        .await;
        Ok(())
    }

    /// The devices of `user`, the last used first.
    pub async fn devices(&self, user: UserId) -> HostrixResult<Vec<Device>> {
        self.stores.devices().of_user(user).await
    }

    /// Forgets the device `id` of `user`, and ends the sessions begun on it;
    /// how many.
    pub async fn revoke_device(&self, user: UserId, id: DeviceId) -> HostrixResult<u64> {
        let mut device = self
            .devices(user)
            .await?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or_else(|| HostrixError::not_found("device", id))?;
        device.revoked_at = Some(self.now());
        self.stores.devices().save(&device).await?;
        let mut ended = 0;
        for open in self.sessions(user).await? {
            if open.device == Some(id) {
                self.stores.sessions().revoke(open.session.id).await?;
                ended += 1;
            }
        }
        self.audit(
            NewEntry::new(Actor::User(user), "user.device_revoke")
                .target(id.to_string())
                .details(serde_json::json!({ "device": device.name, "sessions": ended })),
        )
        .await;
        Ok(ended)
    }

    /// Turns two-factor authentication off for `user`, who lost both their
    /// phone and their recovery codes, on behalf of `by`; ends their
    /// sessions. The password is still asked.
    pub async fn reset_totp(&self, user: UserId, by: Actor) -> HostrixResult<()> {
        let mut account = self.stores.users().get(user).await?;
        if account.totp_secret.take().is_none() {
            return Err(HostrixError::Conflict(
                "two-factor authentication is off".into(),
            ));
        }
        let email = account.email.clone();
        self.stores.users().update(account).await?;
        self.stores.recovery_codes().replace(user, &[]).await?;
        let ended = self.stores.sessions().revoke_all(user, None).await?;
        self.audit(
            NewEntry::new(by, "user.totp_reset")
                .target(email)
                .details(serde_json::json!({ "sessions_ended": ended })),
        )
        .await;
        Ok(())
    }

    /// Checks a two-factor code (once per time step) or uses a recovery code.
    async fn second_factor(&self, user: &User, secret: &str, code: &str) -> HostrixResult<bool> {
        let digits: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        if digits.len() == totp::DIGITS as usize && digits.bytes().all(|b| b.is_ascii_digit()) {
            let Some(key) = totp::base32_decode(secret) else {
                return Err(HostrixError::other("the two-factor secret cannot be read"));
            };
            let Some(step) = totp::matching_step(&key, &digits, self.now().timestamp()) else {
                return Ok(false);
            };
            let mut last = self
                .last_steps
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if last.get(&user.id).is_some_and(|&used| step <= used) {
                return Ok(false);
            }
            last.insert(user.id, step);
            return Ok(true);
        }
        let used = self
            .stores
            .recovery_codes()
            .consume(user.id, &recovery_hash(code))
            .await?;
        if used {
            let left = self.stores.recovery_codes().remaining(user.id).await?;
            self.audit(
                NewEntry::new(Actor::User(user.id), "user.recovery_code_used")
                    .details(serde_json::json!({ "remaining": left })),
            )
            .await;
        }
        Ok(used)
    }

    /// Starts two-factor authentication: a new secret, not saved until
    /// [`enable_totp`](Self::enable_totp) receives a code made from it.
    pub async fn begin_totp(&self, user: UserId) -> HostrixResult<TotpSetup> {
        let account = self.active_user(user).await?;
        let mut key = [0u8; 20];
        getrandom::fill(&mut key).map_err(|e| {
            HostrixError::Unavailable(format!("no randomness from the system: {e}"))
        })?;
        let secret = totp::base32_encode(&key);
        let uri = totp::otpauth_uri(&secret, &account.email);
        Ok(TotpSetup {
            secret: Secret::new(secret),
            uri: Secret::new(uri),
        })
    }

    /// Turns two-factor authentication on, once a code from the app matches
    /// the secret; returns the recovery codes, shown only now. The other
    /// sessions, opened without a second factor, end: only `keep` stays.
    pub async fn enable_totp(
        &self,
        user: UserId,
        proof: &Proof,
        secret: &str,
        code: &str,
        keep: Option<SessionId>,
    ) -> HostrixResult<Vec<String>> {
        let mut account = self.active_user(user).await?;
        if account.totp_secret.is_some() {
            return Err(HostrixError::Conflict(
                "two-factor authentication is already on".into(),
            ));
        }
        // Else whoever finds an open session locks its user out.
        self.prove(&account, proof).await?;
        let key = totp::base32_decode(secret)
            .filter(|k| k.len() >= 10)
            .ok_or_else(|| HostrixError::invalid("the secret is not the one HOSTRIX gave"))?;
        let step = totp::matching_step(&key, code, self.now().timestamp()).ok_or_else(|| {
            HostrixError::invalid("the code does not match: check the time of the phone")
        })?;
        account.totp_secret = Some(totp::base32_encode(&key));
        self.stores.users().update(account).await?;
        self.last_steps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(user, step);
        let codes = self.replace_recovery_codes(user).await?;
        let ended = self.stores.sessions().revoke_all(user, keep).await?;
        self.audit(
            NewEntry::new(Actor::User(user), "user.totp_enable")
                .details(serde_json::json!({ "sessions_ended": ended })),
        )
        .await;
        Ok(codes)
    }

    async fn replace_recovery_codes(&self, user: UserId) -> HostrixResult<Vec<String>> {
        let codes = (0..RECOVERY_CODES)
            .map(|_| new_recovery_code())
            .collect::<HostrixResult<Vec<_>>>()?;
        let hashes: Vec<String> = codes.iter().map(|c| recovery_hash(c)).collect();
        self.stores.recovery_codes().replace(user, &hashes).await?;
        Ok(codes)
    }

    /// Turns two-factor authentication off, once proved.
    pub async fn disable_totp(&self, user: UserId, proof: &Proof) -> HostrixResult<()> {
        let mut account = self.active_user(user).await?;
        if account.totp_secret.is_none() {
            return Err(HostrixError::Conflict(
                "two-factor authentication is off".into(),
            ));
        }
        self.prove(&account, proof).await?;
        account.totp_secret = None;
        self.stores.users().update(account).await?;
        self.stores.recovery_codes().replace(user, &[]).await?;
        self.audit(NewEntry::new(Actor::User(user), "user.totp_disable"))
            .await;
        Ok(())
    }

    /// New recovery codes (the old ones stop working), once proved.
    pub async fn regenerate_recovery_codes(
        &self,
        user: UserId,
        proof: &Proof,
    ) -> HostrixResult<Vec<String>> {
        let account = self.active_user(user).await?;
        if account.totp_secret.is_none() {
            return Err(HostrixError::Conflict(
                "turn two-factor authentication on first".into(),
            ));
        }
        self.prove(&account, proof).await?;
        let codes = self.replace_recovery_codes(user).await?;
        self.audit(NewEntry::new(
            Actor::User(user),
            "user.recovery_codes_regenerate",
        ))
        .await;
        Ok(codes)
    }

    /// Who a session or API token belongs to. Refused when it is unknown,
    /// ended, expired, or its user is disabled.
    pub async fn authenticate(&self, token: &str) -> HostrixResult<Principal> {
        let token = token.trim();
        if looks_like(token, SESSION_PREFIX) {
            self.authenticate_session(token).await
        } else if looks_like(token, TOKEN_PREFIX) {
            self.authenticate_token(token).await
        } else {
            Err(unauthenticated(
                "this is not a HOSTRIX session or API token",
            ))
        }
    }

    /// [`authenticate`](Self::authenticate), for a request that comes `from`
    /// there: what the rules of access refuse it stands in its
    /// [`barriers`](Principal::barriers). Refused when one refuses everything.
    pub async fn admit(&self, token: &str, from: Option<IpAddr>) -> HostrixResult<Principal> {
        let who = self.authenticate(token).await?;
        self.meets(who, from).await
    }

    /// [`admit`](Self::admit), for whoever proved elsewhere that they hold
    /// the session `id`.
    pub async fn admit_session(
        &self,
        id: SessionId,
        from: Option<IpAddr>,
    ) -> HostrixResult<Principal> {
        let sessions = self.stores.sessions();
        let session = sessions.get(id).await.map_err(|e| match e.kind() {
            ErrorKind::NotFound => unauthenticated("this session does not exist"),
            _ => e,
        })?;
        let who = self.of_session(session).await?;
        self.meets(who, from).await
    }

    /// What `user` could do from `session` if they signed in now, from no
    /// known address: for what is told to a device of theirs, that asks for
    /// nothing. The session itself may be over.
    pub async fn away(&self, user: UserId, session: SessionId) -> HostrixResult<Principal> {
        let who = Principal {
            user: self.active_user(user).await?,
            via: Credential::Session(session),
            since: Some(self.now()),
            service: false,
            barriers: Vec::new(),
        };
        self.meets(who, None).await
    }

    /// `who`, with what the rules of access refuse them.
    async fn meets(&self, mut who: Principal, from: Option<IpAddr>) -> HostrixResult<Principal> {
        let context = rules::Context {
            user: &who.user,
            kind: rules::Kind::of(who.via, who.service),
            since: who.since,
            from,
            now: self.now(),
        };
        let mut refusals = Vec::new();
        for record in self.stores.rules().list().await? {
            if !record.enabled {
                continue;
            }
            match rules::AccessRule::read(&record) {
                Ok(rule) => refusals.extend(rule.barrier(&context)),
                // Written by another version: safer closed than open.
                Err(error) => {
                    tracing::error!(%error, "stop it with `hostrixd --suspend-access-rules`");
                    return Err(HostrixError::Permission(error.to_string()));
                }
            }
        }
        if let Some(total) = refusals.iter().find(|barrier| barrier.is_total()) {
            return Err(HostrixError::Permission(total.why.clone()));
        }
        who.barriers.extend(refusals);
        Ok(who)
    }

    async fn active_user(&self, id: UserId) -> HostrixResult<User> {
        match self.stores.users().get(id).await {
            Ok(user) if !user.disabled => Ok(user),
            Ok(_) => Err(unauthenticated("this account is disabled")),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                Err(unauthenticated("this account no longer exists"))
            }
            Err(e) => Err(e),
        }
    }

    async fn authenticate_session(&self, token: &str) -> HostrixResult<Principal> {
        let session = self
            .stores
            .sessions()
            .by_hash(&token_hash(token))
            .await?
            .ok_or_else(|| unauthenticated("this session does not exist"))?;
        self.of_session(session).await
    }

    async fn of_session(&self, session: Session) -> HostrixResult<Principal> {
        let now = self.now();
        if session.revoked_at.is_some() {
            return Err(unauthenticated("this session was ended: sign in again"));
        }
        if session.expires_at <= now {
            return Err(unauthenticated("this session expired: sign in again"));
        }
        let user = self.active_user(session.user).await?;
        // Each use pushes the end back, up to the longest a session lasts;
        // at most once a minute, to spare the database.
        if now - session.last_seen_at >= chrono::Duration::minutes(1) {
            let latest = session.created_at + chrono_duration(self.settings.session_max);
            let expires_at = (now + chrono_duration(self.settings.session_idle)).min(latest);
            self.stores.sessions().touch(session.id, expires_at).await?;
        }
        Ok(Principal {
            user,
            via: Credential::Session(session.id),
            since: Some(session.created_at),
            service: false,
            barriers: Vec::new(),
        })
    }

    async fn authenticate_token(&self, token: &str) -> HostrixResult<Principal> {
        let record = self
            .stores
            .tokens()
            .by_hash(&token_hash(token))
            .await?
            .ok_or_else(|| unauthenticated("this API token does not exist"))?;
        if record.revoked_at.is_some() {
            return Err(unauthenticated("this API token was revoked"));
        }
        if record.expires_at.is_some_and(|at| at <= self.now()) {
            return Err(unauthenticated("this API token expired"));
        }
        let user = self.active_user(record.user).await?;
        let stale = record
            .last_used_at
            .is_none_or(|at| self.now() - at >= chrono::Duration::minutes(1));
        if stale {
            self.stores.tokens().touch(record.id).await?;
        }
        let limit = self.stores.tokens().limit(record.id).await?;
        let service = self.stores.services().get(user.id).await?.is_some();
        let mut barriers = limit.as_ref().map(services::barriers).unwrap_or_default();
        if service {
            barriers.push(services::keyless());
        }
        Ok(Principal {
            user,
            via: Credential::Token(record.id),
            since: None,
            service,
            barriers,
        })
    }

    /// Ends the session of a token.
    pub async fn sign_out(&self, token: &str) -> HostrixResult<()> {
        let session = self
            .stores
            .sessions()
            .by_hash(&token_hash(token.trim()))
            .await?
            .ok_or_else(|| unauthenticated("this session does not exist"))?;
        self.stores.sessions().revoke(session.id).await?;
        self.audit(
            NewEntry::new(Actor::User(session.user), "user.sign_out")
                .target(session.id.to_string()),
        )
        .await;
        Ok(())
    }

    /// Ends every session of a user but `keep`; returns how many were ended.
    pub async fn sign_out_everywhere(
        &self,
        user: UserId,
        keep: Option<SessionId>,
    ) -> HostrixResult<u64> {
        let ended = self.stores.sessions().revoke_all(user, keep).await?;
        self.audit(
            NewEntry::new(Actor::User(user), "user.sign_out_everywhere")
                .details(serde_json::json!({ "sessions": ended })),
        )
        .await;
        Ok(ended)
    }

    /// Changes a password, once proved with the current one, and ends every
    /// other session of the user.
    pub async fn change_password(
        &self,
        user: UserId,
        proof: &Proof,
        new: &str,
        keep: Option<SessionId>,
    ) -> HostrixResult<()> {
        let mut account = self.active_user(user).await?;
        self.prove(&account, proof).await?;
        check_password(new, &account.email)?;
        if verify_password(new, &account.password_hash).await {
            return Err(HostrixError::invalid("the new password is the current one"));
        }
        account.password_hash = hash_password(new).await?;
        self.stores.users().update(account).await?;
        let ended = self.stores.sessions().revoke_all(user, keep).await?;
        self.audit(
            NewEntry::new(Actor::User(user), "user.password_change")
                .details(serde_json::json!({ "sessions_ended": ended })),
        )
        .await;
        Ok(())
    }

    /// Makes an API token for a user; `valid_for` dates it.
    pub async fn create_token(
        &self,
        user: UserId,
        name: &str,
        valid_for: Option<Duration>,
    ) -> HostrixResult<NewToken> {
        let made = self
            .make_token(user, name, valid_for, services::Limits::default())
            .await?;
        self.audit(
            NewEntry::new(Actor::User(user), "token.create")
                .target(made.record.id.to_string())
                .details(serde_json::json!({
                    "name": made.record.name, "expires_at": made.record.expires_at,
                })),
        )
        .await;
        Ok(made)
    }

    /// Makes an API token that does not go beyond `limits`, and writes
    /// nothing of it in the audit log: whoever asks for it does.
    pub async fn make_token(
        &self,
        user: UserId,
        name: &str,
        valid_for: Option<Duration>,
        limits: services::Limits,
    ) -> HostrixResult<NewToken> {
        self.active_user(user).await?;
        let token = new_token(TOKEN_PREFIX)?;
        let now = self.now();
        let record = ApiToken {
            id: ApiTokenId::new(),
            user,
            name: name.trim().to_string(),
            token_hash: token_hash(&token),
            prefix: token.chars().take(TOKEN_PREFIX.len() + 6).collect(),
            created_at: now,
            last_used_at: None,
            expires_at: valid_for.map(|d| now + chrono_duration(d)),
            revoked_at: None,
        };
        match limits.written(record.id) {
            Some(limit) => self.stores.tokens().create_limited(&record, limit).await?,
            None => self.stores.tokens().create(&record).await?,
        }
        Ok(NewToken {
            token: Secret::new(token),
            record,
        })
    }

    /// The tokens of a user not revoked.
    pub async fn tokens(&self, user: UserId) -> HostrixResult<Vec<ApiToken>> {
        self.stores.tokens().of_user(user).await
    }

    /// Revokes a token of a user.
    pub async fn revoke_token(&self, user: UserId, id: ApiTokenId) -> HostrixResult<()> {
        let token = self.stores.tokens().revoke(user, id).await?;
        self.audit(
            NewEntry::new(Actor::User(user), "token.revoke")
                .target(id.to_string())
                .details(serde_json::json!({ "name": token.name })),
        )
        .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
