#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

//! A multi-tenant in-memory `Directory` for the SCIM and sign-in tests.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ko_auth::{
    DirGroup, DirUser, Directory, DirectoryError, MemorySessions, NewUser, Scim, ScimConfig,
    UserUpdate,
};
use ko_kernel::{PersonId, TenantId};

#[derive(Default)]
pub struct Tenant {
    pub domains: Vec<String>,
    pub auto_provision: bool,
    pub users: BTreeMap<PersonId, (DirUser, bool)>, // (user, deleted)
    pub groups: BTreeMap<String, DirGroup>,
    pub roles: BTreeMap<PersonId, BTreeSet<String>>,
    pub teams: BTreeMap<PersonId, BTreeSet<String>>,
}

#[derive(Default)]
pub struct TestDirectory {
    pub tenants: Mutex<BTreeMap<TenantId, Tenant>>,
}

impl TestDirectory {
    pub fn add_tenant(&self, domain: &str, auto_provision: bool) -> TenantId {
        let id = TenantId::new();
        self.tenants.lock().unwrap().insert(
            id,
            Tenant {
                domains: vec![domain.to_owned()],
                auto_provision,
                ..Tenant::default()
            },
        );
        id
    }

    pub fn roles_of(&self, t: TenantId, p: PersonId) -> BTreeSet<String> {
        self.tenants.lock().unwrap()[&t]
            .roles
            .get(&p)
            .cloned()
            .unwrap_or_default()
    }

    pub fn teams_of(&self, t: TenantId, p: PersonId) -> BTreeSet<String> {
        self.tenants.lock().unwrap()[&t]
            .teams
            .get(&p)
            .cloned()
            .unwrap_or_default()
    }
}

fn nf<T>(o: Option<T>) -> Result<T, DirectoryError> {
    o.ok_or(DirectoryError::NotFound)
}

#[async_trait]
impl Directory for TestDirectory {
    async fn tenant_for_email(&self, email: &str) -> Result<Option<TenantId>, DirectoryError> {
        let domain = email.rsplit('@').next().unwrap_or_default();
        Ok(self
            .tenants
            .lock()
            .unwrap()
            .iter()
            .find(|(_, t)| t.domains.iter().any(|d| d == domain))
            .map(|(id, _)| *id))
    }

    async fn member_by_email(
        &self,
        email: &str,
    ) -> Result<Option<(TenantId, DirUser)>, DirectoryError> {
        let all = self.tenants.lock().unwrap();
        Ok(all.iter().find_map(|(id, t)| {
            t.users
                .values()
                .find(|(u, deleted)| !deleted && u.user_name == email)
                .map(|(u, _)| (*id, u.clone()))
        }))
    }

    async fn auto_provision(&self, tenant: TenantId) -> Result<bool, DirectoryError> {
        Ok(nf(self.tenants.lock().unwrap().get(&tenant))?.auto_provision)
    }

    async fn find_user(
        &self,
        tenant: TenantId,
        email: &str,
    ) -> Result<Option<DirUser>, DirectoryError> {
        let all = self.tenants.lock().unwrap();
        let t = nf(all.get(&tenant))?;
        Ok(t.users
            .values()
            .find(|(u, deleted)| !deleted && u.user_name == email)
            .map(|(u, _)| u.clone()))
    }

    async fn get_user(
        &self,
        tenant: TenantId,
        id: PersonId,
    ) -> Result<Option<DirUser>, DirectoryError> {
        let all = self.tenants.lock().unwrap();
        let t = nf(all.get(&tenant))?;
        Ok(t.users
            .get(&id)
            .filter(|(_, deleted)| !deleted)
            .map(|(u, _)| u.clone()))
    }

    async fn list_users(&self, tenant: TenantId) -> Result<Vec<DirUser>, DirectoryError> {
        let all = self.tenants.lock().unwrap();
        let t = nf(all.get(&tenant))?;
        Ok(t.users
            .values()
            .filter(|(_, deleted)| !deleted)
            .map(|(u, _)| u.clone())
            .collect())
    }

    async fn create_user(&self, tenant: TenantId, new: NewUser) -> Result<DirUser, DirectoryError> {
        let mut all = self.tenants.lock().unwrap();
        let t = nf(all.get_mut(&tenant))?;
        if t.users
            .values()
            .any(|(u, deleted)| !deleted && u.user_name == new.user_name)
        {
            return Err(DirectoryError::Conflict);
        }
        let existing = t
            .users
            .iter()
            .find(|(_, (u, _))| u.user_name == new.user_name)
            .map(|(id, _)| *id);
        let id = existing.unwrap_or_else(PersonId::new);
        let user = DirUser {
            id,
            user_name: new.user_name,
            display_name: new.display_name,
            external_id: new.external_id,
            active: new.active,
        };
        t.users.insert(id, (user.clone(), false));
        t.roles.entry(id).or_default().insert("member".to_owned());
        Ok(user)
    }

    async fn update_user(
        &self,
        tenant: TenantId,
        id: PersonId,
        update: UserUpdate,
    ) -> Result<DirUser, DirectoryError> {
        let mut all = self.tenants.lock().unwrap();
        let t = nf(all.get_mut(&tenant))?;
        let (user, deleted) = nf(t.users.get_mut(&id))?;
        if *deleted {
            return Err(DirectoryError::NotFound);
        }
        if let Some(d) = update.display_name {
            user.display_name = d;
        }
        if let Some(e) = update.external_id {
            user.external_id = e;
        }
        if let Some(a) = update.active {
            user.active = a;
        }
        Ok(user.clone())
    }

    async fn delete_user(&self, tenant: TenantId, id: PersonId) -> Result<(), DirectoryError> {
        let mut all = self.tenants.lock().unwrap();
        let t = nf(all.get_mut(&tenant))?;
        let (user, deleted) = nf(t.users.get_mut(&id))?;
        user.active = false;
        *deleted = true;
        Ok(())
    }

    async fn list_groups(&self, tenant: TenantId) -> Result<Vec<DirGroup>, DirectoryError> {
        let all = self.tenants.lock().unwrap();
        Ok(nf(all.get(&tenant))?.groups.values().cloned().collect())
    }

    async fn get_group(
        &self,
        tenant: TenantId,
        id: &str,
    ) -> Result<Option<DirGroup>, DirectoryError> {
        let all = self.tenants.lock().unwrap();
        Ok(nf(all.get(&tenant))?.groups.get(id).cloned())
    }

    async fn put_group(&self, tenant: TenantId, group: DirGroup) -> Result<(), DirectoryError> {
        let mut all = self.tenants.lock().unwrap();
        nf(all.get_mut(&tenant))?
            .groups
            .insert(group.id.clone(), group);
        Ok(())
    }

    async fn delete_group(&self, tenant: TenantId, id: &str) -> Result<(), DirectoryError> {
        let mut all = self.tenants.lock().unwrap();
        nf(all.get_mut(&tenant))?.groups.remove(id);
        Ok(())
    }

    async fn set_memberships(
        &self,
        tenant: TenantId,
        person: PersonId,
        roles: &BTreeSet<String>,
        teams: &BTreeSet<String>,
    ) -> Result<(), DirectoryError> {
        // Keeps `member` (everyone has it); the rest is exactly what groups grant.
        let mut all = self.tenants.lock().unwrap();
        let t = nf(all.get_mut(&tenant))?;
        let mut r = roles.clone();
        r.insert("member".to_owned());
        t.roles.insert(person, r);
        t.teams.insert(person, teams.clone());
        Ok(())
    }
}

pub fn scim(dir: &Arc<TestDirectory>, sessions: &MemorySessions) -> Scim {
    Scim::new(
        dir.clone(),
        Arc::new(sessions.clone()),
        ScimConfig::default(),
    )
}
