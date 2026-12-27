//! Administrative grants are independent of content visibility. The caller
//! must also check access levels before reading or editing protected content.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    AccessAdministrator,
    ContentManager,
    SourceMaintainer,
    FeedbackManager,
    PlatformOperator,
    Auditor,
}

/// Use these names in both authorization decisions and audit records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Permission {
    #[serde(rename = "users.read")]
    UsersRead,
    #[serde(rename = "users.manage_access")]
    UsersManageAccess,
    #[serde(rename = "users.assign_roles")]
    UsersAssignRoles,
    #[serde(rename = "access_levels.manage")]
    AccessLevelsManage,
    #[serde(rename = "access_levels.delegate")]
    AccessLevelsDelegate,
    #[serde(rename = "documents.edit")]
    DocumentsEdit,
    #[serde(rename = "documents.publish")]
    DocumentsPublish,
    #[serde(rename = "documents.archive")]
    DocumentsArchive,
    #[serde(rename = "documents.change_access_level")]
    DocumentsChangeAccessLevel,
    #[serde(rename = "sources.read")]
    SourcesRead,
    #[serde(rename = "sources.manage")]
    SourcesManage,
    #[serde(rename = "sources.promote_release")]
    SourcesPromoteRelease,
    #[serde(rename = "feedback.read")]
    FeedbackRead,
    #[serde(rename = "feedback.claim")]
    FeedbackClaim,
    #[serde(rename = "feedback.resolve")]
    FeedbackResolve,
    #[serde(rename = "feedback.reopen")]
    FeedbackReopen,
    #[serde(rename = "search.reindex")]
    SearchReindex,
    #[serde(rename = "rag.reindex")]
    RagReindex,
    #[serde(rename = "schemas.reindex")]
    SchemasReindex,
    #[serde(rename = "maintenance.inspect")]
    MaintenanceInspect,
    #[serde(rename = "maintenance.purge")]
    MaintenancePurge,
    #[serde(rename = "maintenance.prune")]
    MaintenancePrune,
    #[serde(rename = "settings.appearance")]
    SettingsAppearance,
    #[serde(rename = "settings.navigation")]
    SettingsNavigation,
    #[serde(rename = "audit.read")]
    AuditRead,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum Scope {
    Global,
    Source(String),
    AccessLevel(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    Global,
    Source,
    AccessLevel,
}

impl Scope {
    pub fn kind(&self) -> ScopeKind {
        match self {
            Self::Global => ScopeKind::Global,
            Self::Source(_) => ScopeKind::Source,
            Self::AccessLevel(_) => ScopeKind::AccessLevel,
        }
    }

    /// A scoped id must be the exact stored identifier: no blank, padding or wildcard.
    pub fn is_well_formed(&self) -> bool {
        match self {
            Self::Global => true,
            Self::Source(id) | Self::AccessLevel(id) => {
                !id.is_empty() && id.trim() == id && id != "*"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub role: Role,
    pub scope: Scope,
    pub expires_at: Option<DateTime<Utc>>,
}

impl Grant {
    /// Whether this grant may be saved over the `stored` ones. A grant on a
    /// scope its role does not support gives no access: it may stay exactly as
    /// it is, so other changes can be saved, but never be added or altered.
    pub fn can_be_saved(&self, stored: &[Grant]) -> bool {
        self.role.supports(&self.scope) || stored.contains(self)
    }
}

impl Role {
    fn permissions(self) -> &'static [Permission] {
        use Permission::*;
        match self {
            Self::AccessAdministrator => &[UsersRead, UsersManageAccess, AccessLevelsDelegate],
            Self::ContentManager => &[DocumentsEdit, DocumentsPublish, DocumentsArchive],
            Self::SourceMaintainer => &[
                SourcesRead,
                SourcesManage,
                SourcesPromoteRelease,
                FeedbackRead,
                FeedbackClaim,
                FeedbackResolve,
                FeedbackReopen,
            ],
            Self::FeedbackManager => {
                &[FeedbackRead, FeedbackClaim, FeedbackResolve, FeedbackReopen]
            }
            Self::PlatformOperator => &[
                SearchReindex,
                RagReindex,
                SchemasReindex,
                MaintenanceInspect,
                MaintenancePurge,
                MaintenancePrune,
            ],
            Self::Auditor => &[AuditRead],
        }
    }

    /// Where this role may be granted. No wildcard arm: a new role must decide.
    /// Every permission of the role must support each kind (tested below).
    pub fn scope_kinds(self) -> &'static [ScopeKind] {
        use ScopeKind::*;
        match self {
            Self::ContentManager | Self::SourceMaintainer | Self::FeedbackManager => {
                &[Global, Source]
            }
            Self::AccessAdministrator => &[AccessLevel],
            // An audit event can span several sources, so reads are global.
            Self::PlatformOperator | Self::Auditor => &[Global],
        }
    }

    /// Whether a grant of this role on `scope`, or a check of it against
    /// `scope` as target, is meaningful.
    pub fn supports(self, scope: &Scope) -> bool {
        scope.is_well_formed() && self.scope_kinds().contains(&scope.kind())
    }
}

impl Permission {
    /// Target kinds this action can apply to. No wildcard arm: a new
    /// permission must decide.
    pub fn scope_kinds(self) -> &'static [ScopeKind] {
        use Permission::*;
        use ScopeKind::*;
        match self {
            DocumentsEdit
            | DocumentsPublish
            | DocumentsArchive
            | DocumentsChangeAccessLevel
            | SourcesRead
            | SourcesManage
            | SourcesPromoteRelease
            | FeedbackRead
            | FeedbackClaim
            | FeedbackResolve
            | FeedbackReopen => &[Global, Source],
            UsersRead | UsersManageAccess | AccessLevelsDelegate => &[AccessLevel],
            UsersAssignRoles | AccessLevelsManage | SearchReindex | RagReindex | SchemasReindex
            | MaintenanceInspect | MaintenancePurge | MaintenancePrune | SettingsAppearance
            | SettingsNavigation | AuditRead => &[Global],
        }
    }
}

/// Evaluate grants loaded for one authenticated principal. Super admin remains
/// the existing account flag and cannot be granted via a role assignment.
/// Global operations require a global grant. A source must come from the
/// authoritative resource, never from an unchecked request parameter.
pub fn allows(
    is_admin: bool,
    grants: &[Grant],
    permission: Permission,
    target: &Scope,
    now: DateTime<Utc>,
) -> bool {
    is_admin
        || grants.iter().any(|grant| {
            grant.role.supports(&grant.scope)
                && grant.role.supports(target)
                && (grant.scope == Scope::Global || grant.scope == *target)
                && grant.expires_at.is_none_or(|end| now < end)
                && grant.role.permissions().contains(&permission)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Permission::*;
    use Role::*;

    fn grant(role: Role, scope: Scope) -> Grant {
        Grant {
            role,
            scope,
            expires_at: None,
        }
    }

    #[test]
    fn roles_do_not_cross_source_boundaries_or_combine_into_global_privileges() {
        let a = Scope::Source("a".into());
        let b = Scope::Source("b".into());
        let grants = [
            grant(FeedbackManager, a.clone()),
            grant(ContentManager, b.clone()),
            grant(Auditor, Scope::Global),
        ];
        let can = |action, target| allows(false, &grants, action, target, Utc::now());
        assert!(can(FeedbackClaim, &a));
        assert!(can(DocumentsEdit, &b));
        assert!(can(AuditRead, &Scope::Global));
        assert!(!can(FeedbackClaim, &b));
        assert!(!can(FeedbackClaim, &Scope::Global));
        assert!(!can(DocumentsEdit, &a));
        assert!(!can(DocumentsChangeAccessLevel, &b));
        assert!(!can(FeedbackClaim, &Scope::Source("a/docs".into())));
    }

    const ROLES: [Role; 6] = [
        AccessAdministrator,
        ContentManager,
        SourceMaintainer,
        FeedbackManager,
        PlatformOperator,
        Auditor,
    ];

    // Stops compiling when a role is added: add it to ROLES too.
    fn _every_role_is_in_roles(role: Role) {
        match role {
            AccessAdministrator | ContentManager | SourceMaintainer | FeedbackManager
            | PlatformOperator | Auditor => {}
        }
    }

    #[test]
    fn every_permission_of_a_role_supports_the_scopes_the_role_is_granted_on() {
        for role in ROLES {
            for kind in role.scope_kinds() {
                for permission in role.permissions() {
                    assert!(
                        permission.scope_kinds().contains(kind),
                        "{role:?} can be granted on {kind:?} but {permission:?} cannot apply there"
                    );
                }
            }
        }
    }

    #[test]
    fn source_scope_rejects_malformed_ids_for_every_role() {
        for role in ROLES {
            assert_eq!(role.supports(&Scope::Global), role != AccessAdministrator);
            for id in ["", " ", " padded", "padded ", "*"] {
                assert!(!role.supports(&Scope::Source(id.into())), "{role:?} {id:?}");
            }
        }
        assert!(!PlatformOperator.supports(&Scope::Source("a".into())));
        assert!(!Auditor.supports(&Scope::Source("a".into())));
        assert!(FeedbackManager.supports(&Scope::Source("a".into())));
    }

    #[test]
    fn default_deny_and_legacy_admin_compatibility() {
        let now = Utc::now();
        assert!(!allows(false, &[], FeedbackRead, &Scope::Global, now));
        assert!(allows(true, &[], SettingsAppearance, &Scope::Global, now));
        let target = Scope::AccessLevel("infra-docs".into());
        let grants = [grant(AccessAdministrator, target.clone())];
        assert!(allows(false, &grants, UsersManageAccess, &target, now));
        assert!(allows(false, &grants, AccessLevelsDelegate, &target, now));
        for other in [
            Scope::Global,
            Scope::AccessLevel("infra".into()),
            Scope::Source("infra-docs".into()),
        ] {
            assert!(!allows(false, &grants, UsersManageAccess, &other, now));
        }
        // Old global grants were never active. Do not silently activate them.
        let legacy = [grant(AccessAdministrator, Scope::Global)];
        assert!(!allows(false, &legacy, UsersManageAccess, &target, now));
        assert!(!allows(false, &grants, AccessLevelsManage, &target, now));
        assert!(!allows(false, &grants, UsersAssignRoles, &target, now));
        assert!(!allows(
            false,
            &grants,
            UsersAssignRoles,
            &Scope::Global,
            now
        ));
        assert!(!allows(
            false,
            &grants,
            MaintenancePrune,
            &Scope::Global,
            now
        ));
    }

    #[test]
    fn inactive_grants_can_only_stay_as_stored() {
        let source = Scope::Source("a".into());
        let inactive = grant(Auditor, source.clone());
        let stored = [inactive.clone(), grant(AccessAdministrator, Scope::Global)];
        for target in [&source, &Scope::Global] {
            assert!(!allows(false, &stored, AuditRead, target, Utc::now()));
        }
        assert!(stored.iter().all(|g| g.can_be_saved(&stored)));
        assert!(grant(Auditor, Scope::Global).can_be_saved(&[]));
        assert!(!inactive.can_be_saved(&[]));
        let extended = Grant {
            expires_at: Some(Utc::now()),
            ..inactive
        };
        assert!(!extended.can_be_saved(&stored));
        assert!(!grant(Auditor, Scope::Source("b".into())).can_be_saved(&stored));
    }

    #[test]
    fn invalid_scopes_and_expired_grants_are_ignored() {
        let now = Utc::now();
        let mut operator = grant(PlatformOperator, Scope::Global);
        operator.expires_at = Some(now);
        let grants = [operator, grant(PlatformOperator, Scope::Source("a".into()))];
        assert!(!allows(false, &grants, SearchReindex, &Scope::Global, now));
        assert!(!allows(
            false,
            &grants,
            SearchReindex,
            &Scope::Source("a".into()),
            now
        ));
        assert!(allows(
            false,
            &grants,
            SearchReindex,
            &Scope::Global,
            now - chrono::Duration::seconds(1)
        ));
        for id in ["", " ", " padded", "*"] {
            let target = Scope::Source(id.into());
            assert!(!allows(
                false,
                &[grant(SourceMaintainer, target.clone())],
                SourcesManage,
                &target,
                now
            ));
        }
    }

    #[test]
    fn stable_identifiers_reject_unknown_roles() {
        assert_eq!(
            serde_json::to_string(&FeedbackClaim).unwrap(),
            r#""feedback.claim""#
        );
        assert_eq!(
            serde_json::to_string(&SourceMaintainer).unwrap(),
            r#""source_maintainer""#
        );
        assert!(serde_json::from_str::<Role>(r#""super_admin""#).is_err());
    }
}
