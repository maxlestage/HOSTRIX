//! Which application may reach which on the internal network.
//!
//! A link goes one way: `shop` reaches `api` says nothing of `api` reaching
//! `shop`. Nothing is allowed until someone says so.

use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::Stores;
use crate::db_error;
use crate::models::AppLink;

/// What applications may reach of each other.
#[derive(Debug, Clone, Copy)]
pub struct AppLinkStore<'a>(pub(super) &'a Stores);

impl AppLinkStore<'_> {
    async fn find(&self, from: AppId, to: AppId) -> HostrixResult<Option<AppLink>> {
        AppLink::query()
            .filter(AppLink::FROM_APP.eq(from))
            .filter(AppLink::TO_APP.eq(to))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Lets `from` reach `to`. Answers whether that is new.
    pub async fn allow(&self, from: AppId, to: AppId, by: Option<UserId>) -> HostrixResult<bool> {
        if from == to {
            return Err(HostrixError::invalid(
                "an application always reaches itself: there is nothing to allow",
            ));
        }
        self.0.apps().get(from).await?;
        self.0.apps().get(to).await?;
        if self.find(from, to).await?.is_some() {
            return Ok(false);
        }
        let mut link = AppLink {
            id: 0,
            from_app: from,
            to_app: to,
            created_at: self.0.now(),
            created_by: by,
        };
        link.insert(self.0.db()).await.map_err(db_error)?;
        Ok(true)
    }

    /// `from` no longer reaches `to`. Answers whether it did.
    pub async fn deny(&self, from: AppId, to: AppId) -> HostrixResult<bool> {
        let removed = AppLink::delete_many()
            .filter(AppLink::FROM_APP.eq(from))
            .filter(AppLink::TO_APP.eq(to))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(removed > 0)
    }

    /// Whether `from` may reach `to`.
    pub async fn allowed(&self, from: AppId, to: AppId) -> HostrixResult<bool> {
        Ok(from == to || self.find(from, to).await?.is_some())
    }

    /// What `app` may reach, oldest first.
    pub async fn from(&self, app: AppId) -> HostrixResult<Vec<AppLink>> {
        AppLink::query()
            .filter(AppLink::FROM_APP.eq(app))
            .order_by(AppLink::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// What may reach `app`, oldest first.
    pub async fn to(&self, app: AppId) -> HostrixResult<Vec<AppLink>> {
        AppLink::query()
            .filter(AppLink::TO_APP.eq(app))
            .order_by(AppLink::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Every link, oldest first.
    pub async fn all(&self) -> HostrixResult<Vec<AppLink>> {
        AppLink::query()
            .order_by(AppLink::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }
}
