use crate::call::SipUser;
use rsipstack::transaction::key::TransactionKey;
use std::{
    sync::{Arc, RwLock},
    time::Duration,
};

#[derive(Default)]
pub enum SpamResult {
    #[default]
    Nice,
    Spam,
    IpBlacklist,
    UaBlacklist,
}

impl SpamResult {
    fn is_spam(&self) -> bool {
        !matches!(self, SpamResult::Nice)
    }
}

#[derive(Default)]
struct TransactionCookieInner {
    user: Option<SipUser>,
    spam_result: SpamResult,
    max_duration: Option<Duration>,
    extensions: http::Extensions,
}
#[derive(Clone, Default)]
pub struct TransactionCookie {
    inner: Arc<RwLock<TransactionCookieInner>>,
}

impl From<&TransactionKey> for TransactionCookie {
    fn from(_key: &TransactionKey) -> Self {
        Self {
            inner: Arc::new(RwLock::new(TransactionCookieInner {
                user: None,
                spam_result: SpamResult::Nice,
                max_duration: None,
                extensions: http::Extensions::new(),
            })),
        }
    }
}

impl TransactionCookie {
    pub fn set_user(&self, user: SipUser) {
        if let Ok(mut inner) = self.inner.write() {
            inner.user = Some(user);
        }
    }
    pub fn get_user(&self) -> Option<SipUser> {
        self.inner
            .read()
            .map(|inner| inner.user.clone())
            .ok()
            .flatten()
    }

    pub fn mark_as_spam(&self, r: SpamResult) {
        self.inner
            .try_write()
            .map(|mut inner| {
                inner.spam_result = r;
            })
            .ok();
    }

    pub fn is_spam(&self) -> bool {
        self.inner
            .try_read()
            .map(|inner| inner.spam_result.is_spam())
            .ok()
            .unwrap_or_default()
    }

    pub fn set_max_duration(&self, duration: Duration) {
        self.inner
            .try_write()
            .map(|mut inner| {
                inner.max_duration = Some(duration);
            })
            .ok();
    }

    pub fn get_max_duration(&self) -> Option<Duration> {
        self.inner
            .try_read()
            .map(|inner| inner.max_duration)
            .ok()
            .flatten()
    }

    pub fn with_extensions<F, R>(&self, f: F) -> Option<R>
    where
        F: FnOnce(&http::Extensions) -> R,
    {
        self.inner.read().ok().map(|inner| f(&inner.extensions))
    }

    pub fn with_extensions_mut<F, R>(&self, f: F) -> Option<R>
    where
        F: FnOnce(&mut http::Extensions) -> R,
    {
        self.inner
            .write()
            .ok()
            .map(|mut inner| f(&mut inner.extensions))
    }

    pub fn insert_extension<T: Clone + Send + Sync + 'static>(&self, val: T) {
        self.with_extensions_mut(|ext| ext.insert(val));
    }

    pub fn get_extension<T: Clone + Send + Sync + 'static>(&self) -> Option<T> {
        self.with_extensions(|ext| ext.get::<T>().cloned())
            .flatten()
    }

    /// Owning tenant recorded on the cookie extensions, if any.
    pub fn tenant_id(&self) -> Option<i64> {
        self.with_extensions(hint_tenant_id).flatten()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalleeDisplayName(pub String);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalleeOfflineMarker;

/// Set only after a SIP authentication backend validates the request.
#[derive(Clone)]
pub(crate) struct AuthenticatedSipUser;

/// This inbound INVITE is a CLUSTER CHILD leg of an existing logical call:
/// the peer declared the root session id (CC UUI `leg=` intent) and the
/// proxy seam adopted it. The logical call's quality inspection, recording
/// attribution and CDR stay on the ROOT session at the dispatching node —
/// a second inspection tap here would duplicate the transcript with
/// side labels interpreted from local leg roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterChildLeg;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundTrunkContext {
    pub id: Option<i64>,
    pub name: String,
    /// Configured signaling next hop, including the outbound proxy when used.
    pub dest: Option<String>,
    pub tenant_id: Option<i64>,
}

/// The routing rule (`RouteRule`) that matched and produced this call's
/// dialplan. Attached to dialplan hints by the route matcher so the CDR
/// reporter can attribute the call to the matched route. `id` is `None` for
/// rules that only exist in config files (no database row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedRoute {
    pub id: Option<i64>,
    pub name: String,
    /// Tenant owning the matched route rule (`RouteRule.tenant_id`, set for
    /// database routes; `None` for config-only rules).
    pub tenant_id: Option<i64>,
}

/// Tenant id carried by call-context extensions: the matched route rule's
/// owning tenant wins, then a tenant-tagged outbound trunk context. `None`
/// means a platform/shared call with no tenant attribution.
pub fn hint_tenant_id(ext: &http::Extensions) -> Option<i64> {
    ext.get::<MatchedRoute>()
        .and_then(|route| route.tenant_id)
        .or_else(|| ext.get::<OutboundTrunkContext>().and_then(|trunk| trunk.tenant_id))
}

/// Resolve the owning tenant of a call from its cookie and dialplan hint
/// extensions (used to tag the live-call registry entry at session registration).
pub fn context_tenant_id(
    cookie: &TransactionCookie,
    dialplan_ext: &http::Extensions,
) -> Option<i64> {
    cookie.tenant_id().or_else(|| hint_tenant_id(dialplan_ext))
}

/// A-leg (caller side) SIP peer address `ip:port`, captured from the inbound
/// INVITE's transport connection in `handle_invite`. Surfaced into the CDR as
/// `callerPeer` so consumers (Grafana plugin top-N, IP filtering) need no join
/// against the signaling table. Rides the cookie because early-failure CDRs
/// are reported before any SipSession exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerPeerContext(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrunkContext {
    pub id: Option<i64>,
    pub name: String,
    pub did_numbers: Vec<String>,
}

/// INVITE-with-Replaces takeover context (attended transfer executed by the
/// transferee UA per the REFER-Replaces chain). Carries the verbatim
/// `Replaces` header value from the inbound INVITE; the session attaches it
/// to the outbound target leg INVITE so the target UA auto-answers it as a
/// replacement of its own dialog (no second ring).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferReplacesContext {
    pub header: String,
    /// True when this INVITE is being DELEGATED to the peer node that owns
    /// the replaced session (the takeover will run THERE): the outbound
    /// home-proxy hop must carry the Replaces header verbatim (the peer's
    /// gate consumes it and runs the local takeover) instead of the usual
    /// direct-to-registration routing.
    pub delegate_via_home_proxy: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenant_id_prefers_matched_route_then_trunk_context() {
        let mut ext = http::Extensions::new();
        ext.insert(OutboundTrunkContext {
            id: None,
            name: "trunk".into(),
            dest: None,
            tenant_id: Some(9),
        });
        assert_eq!(hint_tenant_id(&ext), Some(9));
        ext.insert(MatchedRoute {
            id: Some(1),
            name: "route".into(),
            tenant_id: Some(4),
        });
        assert_eq!(hint_tenant_id(&ext), Some(4), "route tenant wins over trunk context");

        let cookie = TransactionCookie::default();
        cookie.insert_extension(MatchedRoute {
            id: None,
            name: "cookie-route".into(),
            tenant_id: Some(12),
        });
        let dialplan_ext = http::Extensions::new();
        assert_eq!(context_tenant_id(&cookie, &dialplan_ext), Some(12));
        assert_eq!(cookie.tenant_id(), Some(12));

        let empty_cookie = TransactionCookie::default();
        let mut dialplan_ext = http::Extensions::new();
        dialplan_ext.insert(MatchedRoute {
            id: None,
            name: "dialplan-route".into(),
            tenant_id: Some(5),
        });
        assert_eq!(context_tenant_id(&empty_cookie, &dialplan_ext), Some(5));
        assert_eq!(context_tenant_id(&empty_cookie, &http::Extensions::new()), None);
    }
}
