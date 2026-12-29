#![forbid(unsafe_code)]
//! Scope-based authorization helpers for RustPBX control-plane services.

use std::fmt;

pub const CAMPAIGN_READ: &str = "campaign:read";
pub const CAMPAIGN_WRITE: &str = "campaign:write";
pub const CAMPAIGN_ADMIN: &str = "campaign:admin";
pub const FLOW_READ: &str = "flow:read";
pub const FLOW_WRITE: &str = "flow:write";
pub const BILLING_READ: &str = "billing:read";
pub const BILLING_WRITE: &str = "billing:write";
pub const TENANT_READ: &str = "tenant:read";
pub const TENANT_WRITE: &str = "tenant:write";
pub const TOKEN_READ: &str = "token:read";
pub const TOKEN_WRITE: &str = "token:write";
pub const AUDIT_READ: &str = "audit:read";

// Main PBX console permissions exposed as token scopes. These strings are
// identical to the console RBAC permission names (`resource:action`), so the
// API auth middleware maps a token scope directly to `has_permission`.
pub const EXTENSIONS_READ: &str = "extensions:read";
pub const EXTENSIONS_WRITE: &str = "extensions:write";
pub const EXTENSIONS_DELETE: &str = "extensions:delete";
pub const TRUNKS_READ: &str = "trunks:read";
pub const TRUNKS_WRITE: &str = "trunks:write";
pub const ROUTES_READ: &str = "routes:read";
pub const ROUTES_WRITE: &str = "routes:write";
pub const DEPARTMENTS_READ: &str = "departments:read";
pub const DEPARTMENTS_WRITE: &str = "departments:write";
pub const USERS_MANAGE: &str = "users:manage";
pub const SYSTEM_READ: &str = "system:read";
pub const SYSTEM_WRITE: &str = "system:write";
pub const CDR_READ: &str = "cdr:read";
pub const CDR_WRITE: &str = "cdr:write";
pub const CDR_DELETE: &str = "cdr:delete";
pub const CALL_RECORDS_REVEAL_PHONE: &str = "call_records:reveal_phone";
pub const CALLCONTROL_READ: &str = "callcontrol:read";
pub const CALLCONTROL_COMMAND: &str = "callcontrol:command";
pub const SIPFLOW_READ: &str = "sipflow:read";
pub const REPORTS_READ: &str = "reports:read";
pub const DASHBOARD_READ: &str = "dashboard:read";
pub const AMI_ACCESS: &str = "ami:access";
pub const CC_REPORTS_READ: &str = "cc_reports:read";

/// Every scope the control plane understands. Token issuance rejects unknown
/// scopes so typos cannot silently create over- or under-privileged tokens.
pub const KNOWN_SCOPES: &[&str] = &[
    CAMPAIGN_READ,
    CAMPAIGN_WRITE,
    CAMPAIGN_ADMIN,
    FLOW_READ,
    FLOW_WRITE,
    BILLING_READ,
    BILLING_WRITE,
    TENANT_READ,
    TENANT_WRITE,
    TOKEN_READ,
    TOKEN_WRITE,
    AUDIT_READ,
    EXTENSIONS_READ,
    EXTENSIONS_WRITE,
    EXTENSIONS_DELETE,
    TRUNKS_READ,
    TRUNKS_WRITE,
    ROUTES_READ,
    ROUTES_WRITE,
    DEPARTMENTS_READ,
    DEPARTMENTS_WRITE,
    USERS_MANAGE,
    SYSTEM_READ,
    SYSTEM_WRITE,
    CDR_READ,
    CDR_WRITE,
    CDR_DELETE,
    CALL_RECORDS_REVEAL_PHONE,
    CALLCONTROL_READ,
    CALLCONTROL_COMMAND,
    SIPFLOW_READ,
    REPORTS_READ,
    DASHBOARD_READ,
    AMI_ACCESS,
    CC_REPORTS_READ,
];

pub fn is_known_scope(scope: &str) -> bool {
    KNOWN_SCOPES.contains(&scope)
}

/// All scopes for a platform bootstrap token.
pub fn all_scopes() -> Vec<String> {
    KNOWN_SCOPES.iter().map(|s| (*s).to_string()).collect()
}

pub fn validate_known_scopes(scopes: &[String]) -> Result<(), AuthzError> {
    if scopes.is_empty() {
        return Err(AuthzError("at least one scope is required".to_string()));
    }
    for scope in scopes {
        if !is_known_scope(scope) {
            return Err(AuthzError(format!("unknown scope: {scope}")));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthzError(pub String);

impl fmt::Display for AuthzError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AuthzError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub tenant_id: i64,
    pub scopes: Vec<String>,
}

impl Principal {
    pub fn new(tenant_id: i64, scopes: Vec<String>) -> Self {
        Self { tenant_id, scopes }
    }

    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

pub fn require_scope(principal: &Principal, scope: &str) -> Result<(), AuthzError> {
    if principal.has_scope(scope) {
        Ok(())
    } else {
        Err(AuthzError(format!("missing scope: {scope}")))
    }
}

pub fn require_tenant(
    principal: &Principal,
    resource_tenant_id: Option<i64>,
) -> Result<(), AuthzError> {
    match resource_tenant_id {
        Some(tenant_id) if tenant_id == principal.tenant_id => Ok(()),
        Some(_) => Err(AuthzError("cross-tenant access denied".to_string())),
        None => Err(AuthzError("resource tenant is missing".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_and_tenant_are_both_required() {
        let principal = Principal::new(2, vec![CAMPAIGN_READ.to_string()]);
        assert!(require_scope(&principal, CAMPAIGN_READ).is_ok());
        assert!(require_scope(&principal, CAMPAIGN_WRITE).is_err());
        assert!(require_tenant(&principal, Some(2)).is_ok());
        assert!(require_tenant(&principal, Some(1)).is_err());
    }

    #[test]
    fn unknown_scopes_are_rejected() {
        assert!(validate_known_scopes(&[CAMPAIGN_READ.to_string()]).is_ok());
        assert!(validate_known_scopes(&["campaign:raed".to_string()]).is_err());
        assert!(validate_known_scopes(&[]).is_err());
    }

    #[test]
    fn console_permissions_are_known_scopes() {
        for scope in [
            EXTENSIONS_READ,
            EXTENSIONS_WRITE,
            EXTENSIONS_DELETE,
            TRUNKS_READ,
            TRUNKS_WRITE,
            ROUTES_READ,
            ROUTES_WRITE,
            DEPARTMENTS_READ,
            DEPARTMENTS_WRITE,
            USERS_MANAGE,
            SYSTEM_READ,
            SYSTEM_WRITE,
            CDR_READ,
            CDR_WRITE,
            CDR_DELETE,
            CALL_RECORDS_REVEAL_PHONE,
            CALLCONTROL_READ,
            CALLCONTROL_COMMAND,
            SIPFLOW_READ,
            REPORTS_READ,
            DASHBOARD_READ,
            AMI_ACCESS,
            CC_REPORTS_READ,
        ] {
            assert!(is_known_scope(scope), "missing known scope {scope}");
        }
        let all = all_scopes();
        let mut unique = all.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), all.len(), "KNOWN_SCOPES contains duplicates");
    }
}
