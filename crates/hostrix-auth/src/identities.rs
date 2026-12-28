//! Signing in with a provider.
//!
//! A provider says who someone is: `subject`, at `issuer`, and an e-mail
//! address it vouches for. The account must exist already: nobody gets one by
//! signing in. The first time, it is the one of that address, which is then
//! **linked** to that person; from then on the link alone counts, so that an
//! address given to someone else at the provider does not give them the
//! account. Unlinking it ([`Auth::unlink_identity`]) is for whoever manages
//! the users.
//!
//! The rest is as with a password: a disabled account does not sign in, its
//! second factor is asked, and each sign-in is in the audit log.

use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};

use hostrix_database::models::User;

use crate::{Auth, NewSession, SESSION_PREFIX, SignIn, hash_password, new_token, unauthenticated};

/// Who a provider recognised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvenIdentity {
    /// The provider.
    pub issuer: String,
    /// The person, there.
    pub subject: String,
    /// Their address, if the provider vouches for it.
    pub email: Option<String>,
}

impl Auth {
    /// Opens a session for whoever `who` is here. Of `attempt`, the address
    /// and the password are not read: the code, the device and where it
    /// comes from are.
    pub async fn sign_in_as(
        &self,
        who: &ProvenIdentity,
        mut attempt: SignIn,
    ) -> HostrixResult<NewSession> {
        let users = self.stores.users();
        let linked = self
            .stores
            .identities()
            .find(&who.issuer, &who.subject)
            .await?;
        let user = match (&linked, &who.email) {
            (Some(link), _) => users.get(link.user).await?,
            (None, None) => {
                return Err(self
                    .no_account(&attempt, None, "the provider vouches for no e-mail address")
                    .await);
            }
            (None, Some(email)) => match users.by_email(email).await {
                Ok(user) => user,
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidInput) => {
                    let why = "no account of HOSTRIX has this address: ask an admin for one";
                    return Err(self.no_account(&attempt, Some(email), why).await);
                }
                Err(e) => return Err(e),
            },
        };
        // Who made this account held an invitation, not the address: whoever
        // the address belongs to takes it, and they are out.
        let user = if linked.is_none() && self.stores.users().is_to_prove(user.id).await? {
            self.take_over(user).await?
        } else {
            user
        };
        attempt.email.clone_from(&user.email);
        if user.disabled {
            let why = "this account is disabled";
            return Err(self.no_account(&attempt, Some(&user.email), why).await);
        }
        if linked.is_none()
            && let Some(other) = self.stores.identities().of_user(user.id).await?
            && other.issuer == who.issuer
        {
            let why = "this account is linked to someone else at the provider: \
                       an admin can unlink it";
            return Err(self.no_account(&attempt, Some(&user.email), why).await);
        }
        // Only its code can be guessed: without one, who fails with its
        // password keeps nobody out.
        let _trying = if user.totp_secret.is_some() {
            Some(self.check_lock(&attempt).await?)
        } else {
            None
        };
        self.check_code(&user, &attempt).await?;
        if linked.is_none() {
            self.stores
                .identities()
                .link(user.id, &who.issuer, &who.subject)
                .await?;
            self.audit(
                NewEntry::new(Actor::User(user.id), "user.identity_link")
                    .target(user.email.clone())
                    .details(serde_json::json!({ "issuer": who.issuer, "subject": who.subject })),
            )
            .await;
        }
        self.open(&user, attempt, &who.issuer).await
    }

    /// Leaves nothing of `user` to who made the account: neither password, nor
    /// second factor, nor session, nor token.
    async fn take_over(&self, mut user: User) -> HostrixResult<User> {
        user.password_hash = hash_password(&new_token(SESSION_PREFIX)?).await?;
        user.totp_secret = None;
        let user = self.stores.users().update(user).await?;
        self.stores.recovery_codes().replace(user.id, &[]).await?;
        self.stores.sessions().revoke_all(user.id, None).await?;
        for token in self.stores.tokens().of_user(user.id).await? {
            self.stores.tokens().revoke(user.id, token.id).await?;
        }
        for mut device in self.stores.devices().of_user(user.id).await? {
            device.revoked_at = Some(self.now());
            self.stores.devices().save(&device).await?;
        }
        self.stores.users().proved(user.id).await?;
        self.audit(
            NewEntry::new(Actor::User(user.id), "user.address_proved").target(user.email.clone()),
        )
        .await;
        Ok(user)
    }

    /// Writes that nobody was signed in, and says why.
    async fn no_account(&self, attempt: &SignIn, email: Option<&str>, why: &str) -> HostrixError {
        let mut entry = NewEntry::new(Actor::System("auth".into()), "user.sign_in_failed")
            .details(serde_json::json!({ "reason": why }));
        if let Some(email) = email {
            entry = entry.target(email.trim().to_lowercase());
        }
        if let Some(ip) = &attempt.ip {
            entry = entry.ip(ip.clone());
        }
        self.audit(entry).await;
        unauthenticated(why)
    }

    /// Forgets who `user` is at the provider, on behalf of `by`, and ends
    /// their sessions: the next to sign in there with the address of the
    /// account is linked to it.
    pub async fn unlink_identity(&self, user: UserId, by: Actor) -> HostrixResult<()> {
        let account = self.stores.users().get(user).await?;
        if !self.stores.identities().unlink(user).await? {
            return Err(HostrixError::not_found("identity of the user", user));
        }
        let ended = self.stores.sessions().revoke_all(user, None).await?;
        self.audit(
            NewEntry::new(by, "user.identity_unlink")
                .target(account.email)
                .details(serde_json::json!({ "sessions_ended": ended })),
        )
        .await;
        Ok(())
    }
}
