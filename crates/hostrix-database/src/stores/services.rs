//! The programs that act by themselves, whom they trust, and the rules of
//! access.

use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::{Stores, missing};
use crate::db_error;
use crate::models::{
    AccessRuleRecord, ApiToken, GrantRecord, Role, ServiceAccount, ServiceTrust, TokenLimit, User,
};

/// The domain of the addresses of the service accounts: nobody receives mail
/// there, and no provider vouches for it.
pub const SERVICE_DOMAIN: &str = "services.hostrix.internal";

/// What stands for the password of a service account: no password matches.
const NO_PASSWORD: &str = "$argon2id$none";

/// The longest name of a service account or of a rule.
const MAX_NAME: usize = 40;

/// The longest description of a service account.
const MAX_DESCRIPTION: usize = 200;

/// Checks the name of a service account or of a rule: lower case, digits and
/// dashes.
pub fn check_name(name: &str) -> HostrixResult<()> {
    let fits = !name.is_empty()
        && name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if fits {
        return Ok(());
    }
    Err(HostrixError::invalid(format!(
        "`{name}` is not a name: 1 to {MAX_NAME} lower case letters, digits and dashes, from a \
         letter"
    )))
}

fn described(description: &str) -> HostrixResult<String> {
    let description = description.trim();
    if description.chars().count() > MAX_DESCRIPTION {
        return Err(HostrixError::invalid(format!(
            "the description is longer than {MAX_DESCRIPTION} characters"
        )));
    }
    Ok(description.to_owned())
}

/// The service accounts.
#[derive(Debug, Clone, Copy)]
pub struct ServiceStore<'a>(pub(super) &'a Stores);

impl ServiceStore<'_> {
    /// Makes one, with the user it acts as.
    pub async fn create(
        &self,
        name: &str,
        description: &str,
        role: Role,
        by: Option<UserId>,
    ) -> HostrixResult<(ServiceAccount, User)> {
        check_name(name)?;
        let description = described(description)?;
        let email = format!("{name}@{SERVICE_DOMAIN}");
        // One that was not made to its end is made again.
        let user = match self.0.users().by_email(&email).await {
            Ok(user) if self.get(user.id).await?.is_none() => user,
            Ok(_) => {
                return Err(HostrixError::Conflict(format!(
                    "a service account is named `{name}` already"
                )));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let users = self.0.users();
                users.create(&email, name, role, NO_PASSWORD.into()).await?
            }
            Err(e) => return Err(e),
        };
        let mut account = ServiceAccount {
            user: user.id,
            name: name.to_owned(),
            description,
            created_at: self.0.now(),
            created_by: by,
        };
        account.insert(self.0.db()).await.map_err(db_error)?;
        Ok((account, user))
    }

    /// Says what one is for.
    pub async fn describe(&self, user: UserId, description: &str) -> HostrixResult<ServiceAccount> {
        let description = described(description)?;
        let mut account = self
            .get(user)
            .await?
            .ok_or_else(|| missing("service account", user))?;
        account.description = description;
        account.update(self.0.db()).await.map_err(db_error)?;
        Ok(account)
    }

    /// The service account that `user` is, if it is one.
    pub async fn get(&self, user: UserId) -> HostrixResult<Option<ServiceAccount>> {
        ServiceAccount::find(self.0.db(), user)
            .await
            .map_err(db_error)
    }

    /// One, by its name.
    pub async fn by_name(&self, name: &str) -> HostrixResult<ServiceAccount> {
        ServiceAccount::query()
            .filter(ServiceAccount::NAME.eq(name.to_owned()))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("service account", name))
    }

    /// Every one, by name.
    pub async fn list(&self) -> HostrixResult<Vec<ServiceAccount>> {
        ServiceAccount::query()
            .order_by(ServiceAccount::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Deletes one, with its keys, whom it trusts and the roles it was
    /// given. The audit log keeps its identifier.
    pub async fn delete(&self, user: UserId) -> HostrixResult<ServiceAccount> {
        let account = self
            .get(user)
            .await?
            .ok_or_else(|| missing("service account", user))?;
        // Those revoked too.
        let tokens = ApiToken::query()
            .filter(ApiToken::USER.eq(user))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        self.0
            .db()
            .transaction(move |tx| {
                let tokens = tokens.clone();
                Box::pin(async move {
                    for token in tokens {
                        ApiToken::delete_by_key(tx, token.id).await?;
                        TokenLimit::delete_by_key(tx, token.id).await?;
                    }
                    ServiceTrust::delete_many()
                        .filter(ServiceTrust::USER.eq(user))
                        .execute(tx)
                        .await?;
                    GrantRecord::delete_many()
                        .filter(GrantRecord::USER.eq(user))
                        .execute(tx)
                        .await?;
                    ServiceAccount::delete_by_key(tx, user).await?;
                    User::delete_by_key(tx, user).await?;
                    Ok(())
                })
            })
            .await
            .map_err(db_error)?;
        Ok(account)
    }

    /// Lets whoever `trust` describes act as its service account.
    pub async fn trust(&self, mut trust: ServiceTrust) -> HostrixResult<ServiceTrust> {
        let same = |t: &ServiceTrust| {
            t.issuer == trust.issuer && t.subject == trust.subject && t.audience == trust.audience
        };
        if self.trusts(trust.user).await?.iter().any(same) {
            return Err(HostrixError::Conflict(
                "this service account trusts them already".into(),
            ));
        }
        trust.id = 0;
        trust.created_at = self.0.now();
        trust.insert(self.0.db()).await.map_err(db_error)?;
        Ok(trust)
    }

    /// Whom the service account `user` trusts.
    pub async fn trusts(&self, user: UserId) -> HostrixResult<Vec<ServiceTrust>> {
        ServiceTrust::query()
            .filter(ServiceTrust::USER.eq(user))
            .order_by(ServiceTrust::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// No longer trusts them.
    pub async fn distrust(&self, user: UserId, id: i64) -> HostrixResult<ServiceTrust> {
        let trust = ServiceTrust::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .filter(|t| t.user == user)
            .ok_or_else(|| missing("trust", id))?;
        ServiceTrust::delete_by_key(self.0.db(), id)
            .await
            .map_err(db_error)?;
        Ok(trust)
    }
}

/// The rules of access.
#[derive(Debug, Clone, Copy)]
pub struct RuleStore<'a>(pub(super) &'a Stores);

impl RuleStore<'_> {
    /// Writes the rule `name`, in place of the one that had this name.
    pub async fn set(
        &self,
        name: &str,
        enabled: bool,
        content: String,
        by: Option<UserId>,
    ) -> HostrixResult<AccessRuleRecord> {
        check_name(name)?;
        let now = self.0.now();
        if let Some(mut record) = self.get(name).await? {
            record.enabled = enabled;
            record.content = content;
            record.updated_at = now;
            record.update(self.0.db()).await.map_err(db_error)?;
            return Ok(record);
        }
        let mut record = AccessRuleRecord {
            id: 0,
            name: name.to_owned(),
            enabled,
            content,
            created_at: now,
            created_by: by,
            updated_at: now,
        };
        record.insert(self.0.db()).await.map_err(db_error)?;
        Ok(record)
    }

    /// The rule `name`.
    pub async fn get(&self, name: &str) -> HostrixResult<Option<AccessRuleRecord>> {
        AccessRuleRecord::query()
            .filter(AccessRuleRecord::NAME.eq(name.to_owned()))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Every one, by name.
    pub async fn list(&self) -> HostrixResult<Vec<AccessRuleRecord>> {
        AccessRuleRecord::query()
            .order_by(AccessRuleRecord::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Removes the rule `name`; whether there was one.
    pub async fn remove(&self, name: &str) -> HostrixResult<bool> {
        let Some(record) = self.get(name).await? else {
            return Ok(false);
        };
        AccessRuleRecord::delete_by_key(self.0.db(), record.id)
            .await
            .map_err(db_error)?;
        Ok(true)
    }

    /// Stops every rule, for whoever is kept out by one; how many counted.
    pub async fn suspend(&self) -> HostrixResult<usize> {
        let mut stopped = 0;
        for mut record in self.list().await? {
            if record.enabled {
                record.enabled = false;
                record.updated_at = self.0.now();
                record.update(self.0.db()).await.map_err(db_error)?;
                stopped += 1;
            }
        }
        Ok(stopped)
    }
}
