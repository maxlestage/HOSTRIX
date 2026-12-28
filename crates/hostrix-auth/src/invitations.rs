//! Invitations to an organisation.
//!
//! Whoever manages the access of an organisation invites an e-mail address
//! with a role. HOSTRIX sends nothing: the invitation's token is shown once
//! to who made it, to pass on. Whoever holds it joins: signed in with that
//! address, or by making their account with it (a `guest` of the
//! installation, a member of the organisation). A token is used once, and
//! for seven days.

use hostrix_contracts::prelude::*;
use hostrix_database::models::{GrantRecord, Invitation, Role, User};
use hostrix_database::stores::NewInvitation;
use hostrix_permissions::{Access, Place};

use crate::{Auth, looks_like, new_token, token_hash};

/// What an invitation token starts with.
pub const INVITATION_PREFIX: &str = "hxi_";

/// For how many days an invitation may be accepted.
pub const INVITATION_DAYS: i64 = 7;

fn no_such_invitation() -> HostrixError {
    HostrixError::not_found(
        "invitation",
        "with this token (used, withdrawn or expired?)",
    )
}

impl Auth {
    /// Invites `email` to `organization` with `role`. Returns the
    /// invitation and its token, which is not kept: only its hash is.
    pub async fn invite(
        &self,
        organization: OrganizationId,
        email: &str,
        role: Role,
        by: UserId,
    ) -> HostrixResult<(Invitation, String)> {
        if matches!(role, Role::Guest | Role::Owner) {
            return Err(HostrixError::invalid(
                "nobody is invited as guest or owner: these are roles of the installation",
            ));
        }
        let token = new_token(INVITATION_PREFIX)?;
        let invitation = self
            .stores
            .organizations()
            .invite(NewInvitation {
                organization,
                email: email.to_owned(),
                role,
                token_hash: token_hash(&token),
                expires_at: self.now() + chrono::Duration::days(INVITATION_DAYS),
                by: Some(by),
            })
            .await?;
        Ok((invitation, token))
    }

    /// The invitation made with `token`, while it waits.
    pub async fn invitation(&self, token: &str) -> HostrixResult<Invitation> {
        let token = token.trim();
        if !looks_like(token, INVITATION_PREFIX) {
            return Err(no_such_invitation());
        }
        let invitation = self
            .stores
            .organizations()
            .invitation(&token_hash(token))
            .await?
            .ok_or_else(no_such_invitation)?;
        // It is worth what who made it may still give.
        if let Some(by) = invitation.created_by {
            let by = self.stores.users().get(by).await?;
            let given = self.stores.grants().of_user(by.id).await?;
            let place = Place::organization(invitation.organization);
            let access = Access::of(by.role, &given);
            if by.disabled || access.check_give(invitation.role, &place).is_err() {
                return Err(no_such_invitation());
            }
        }
        Ok(invitation)
    }

    /// `user`, signed in, accepts the invitation of `token`: it must be
    /// for their e-mail address.
    pub async fn accept_invitation(
        &self,
        token: &str,
        user: &User,
    ) -> HostrixResult<(Invitation, GrantRecord)> {
        let invitation = self.invitation(token).await?;
        if invitation.email != user.email {
            // Said the same as for no invitation: a token is not tried
            // against addresses.
            return Err(no_such_invitation());
        }
        let grant = self
            .stores
            .organizations()
            .accept(&invitation, user.id)
            .await?;
        Ok((invitation, grant))
    }

    /// Whoever holds `token` and has no account yet makes it, with the
    /// address invited, and joins. The account is a `guest` of the
    /// installation: it has what the organisation gives it, nothing more.
    pub async fn join(
        &self,
        token: &str,
        name: &str,
        password: &str,
    ) -> HostrixResult<(Invitation, User, GrantRecord)> {
        let invitation = self.invitation(token).await?;
        let organizations = self.stores.organizations();
        if self
            .stores
            .users()
            .by_email(&invitation.email)
            .await
            .is_ok()
        {
            return Err(HostrixError::Conflict(
                "this address has an account already: sign in, then accept the invitation".into(),
            ));
        }
        // Before the account is made: no account without its place.
        organizations.check_room(invitation.organization).await?;
        let user = self
            .create_user(&invitation.email, name, Role::Guest, password)
            .await?;
        // Holding the invitation does not say the address is theirs.
        self.stores.users().to_prove(user.id).await?;
        let grant = organizations.accept(&invitation, user.id).await?;
        Ok((invitation, user, grant))
    }
}
