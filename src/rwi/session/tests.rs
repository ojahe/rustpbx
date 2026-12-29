use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rwi::auth::RwiIdentity;

    fn create_test_identity() -> RwiIdentity {
        RwiIdentity {
            token: "test-token".to_string(),
            scopes: vec!["call.control".to_string()],
        }
    }

    fn create_test_session() -> RwiSession {
        let identity = create_test_identity();
        RwiSession::new(identity)
    }

    #[test]
    fn test_session_creation() {
        let identity = create_test_identity();
        let session = RwiSession::new(identity.clone());

        assert!(!session.id.is_empty());
        assert_eq!(session.identity.token, "test-token");
        assert!(session.subscribed_contexts.is_empty());
        assert!(session.owned_calls.is_empty());
    }

    #[test]
    fn test_subscribe() {
        let mut session = create_test_session();
        session.subscribe(vec!["context1".to_string(), "context2".to_string()]);

        assert!(session.subscribed_contexts.contains("context1"));
        assert!(session.subscribed_contexts.contains("context2"));
        assert_eq!(session.subscribed_contexts.len(), 2);
    }

    #[test]
    fn test_unsubscribe() {
        let mut session = create_test_session();
        session.subscribe(vec!["context1".to_string(), "context2".to_string()]);
        session.unsubscribe(&["context1".to_string()]);

        assert!(!session.subscribed_contexts.contains("context1"));
        assert!(session.subscribed_contexts.contains("context2"));
    }

    #[test]
    fn test_claim_call() {
        let mut session = create_test_session();

        let result = session.claim_call("call-001".to_string(), OwnershipMode::Control);
        assert!(result);
        assert!(session.owns_call("call-001"));

        let result = session.claim_call("call-001".to_string(), OwnershipMode::Control);
        assert!(!result);
    }

    #[test]
    fn test_release_call() {
        let mut session = create_test_session();

        session.claim_call("call-001".to_string(), OwnershipMode::Control);
        assert!(session.owns_call("call-001"));

        let result = session.release_call("call-001");
        assert!(result);
        assert!(!session.owns_call("call-001"));

        let result = session.release_call("nonexistent");
        assert!(!result);
    }

    #[test]
    fn test_list_owned_calls() {
        let mut session = create_test_session();

        session.claim_call("call-001".to_string(), OwnershipMode::Control);
        session.claim_call("call-002".to_string(), OwnershipMode::Listen);

        assert!(session.owns_call("call-001"));
        assert!(session.owns_call("call-002"));
        assert!(!session.owns_call("call-003"));
    }

    #[test]
    fn test_record_modes_map_to_output_channels() {
        let mut request: RecordStartRequest = serde_json::from_value(serde_json::json!({
            "call_id": "call-001",
            "mode": "mixed",
            "storage": { "path": "/tmp/call.wav" }
        }))
        .unwrap();
        assert_eq!(request.channels().unwrap(), 1);

        request.mode = "separate_legs".to_string();
        assert_eq!(request.channels().unwrap(), 2);

        request.mode = "unknown".to_string();
        assert!(request.channels().is_err());
    }

    #[test]
    fn test_record_start_deserializes_segment_fields() {
        let request: RecordStartRequest = serde_json::from_value(serde_json::json!({
            "call_id": "call-001",
            "mode": "separate_legs",
            "segment_type": "consult",
            "id": "abc123",
            "storage": { "path": "" }
        }))
        .unwrap();
        assert_eq!(request.segment_type.as_deref(), Some("consult"));
        assert_eq!(request.id.as_deref(), Some("abc123"));
        assert_eq!(request.channels().unwrap(), 2);
    }
}
