use super::*;

fn record() -> Value {
    json!({
        "version": 1,
        "session": {
            "userId": "fixture-owner",
            "login": "fixture",
            "password": "fixture-only",
            "settings": {}
        },
        "appSettings": {},
        "localStorage": {},
        "messages": [{
            "id": "fixture-message",
            "ownerId": "fixture-owner",
            "conversationId": "fixture-peer",
            "senderId": "fixture-owner",
            "targetId": "fixture-peer",
            "kind": "text",
            "text": "fixture history",
            "createdAt": 1,
            "sequence": 1,
            "delivery": "sent"
        }]
    })
}

#[test]
fn generated_migration_records_preserve_optional_identity_and_zeroizing_secrets() {
    for identity in [None, Some(Value::Null), Some(json!("fixture-identity"))] {
        let mut data = record();
        if let Some(identity) = identity {
            data["identity"] = identity;
        }
        let parsed: ElectronExport = serde_json::from_value(data).unwrap();
        let _: &Zeroizing<String> = &parsed.session.password;
        let _: &Option<Zeroizing<String>> = &parsed.identity;
        assert_eq!(parsed.version, VERSION);
        assert_eq!(parsed.messages.len(), 1);
        assert!(parsed.messages[0].file.is_none());
    }
}

#[test]
fn schema_required_export_and_session_fields_match_generated_deserialization() {
    let required = [
        (
            &["version", "session", "appSettings", "localStorage", "messages"][..],
            None,
        ),
        (
            &["userId", "login", "password", "settings"][..],
            Some("session"),
        ),
    ];
    for (names, target) in required {
        for field in names {
            let mut data = record();
            let fields = if let Some(target) = target {
                data[target].as_object_mut().unwrap()
            } else {
                data.as_object_mut().unwrap()
            };
            fields.remove(*field);
            assert!(serde_json::from_value::<ElectronExport>(data).is_err());
        }
    }
}

#[test]
fn generated_export_and_session_reject_unknown_fields_and_wrong_shapes() {
    for variant in 0..6 {
        let mut data = record();
        match variant {
            0 => data["unknown"] = json!(true),
            1 => data["session"]["unknown"] = json!(true),
            2 => data["session"]["password"] = Value::Null,
            3 => data["identity"] = json!({}),
            4 => data["localStorage"]["unknown"] = json!(1),
            _ => data["messages"][0]["sequence"] = json!(1.5),
        }
        assert!(serde_json::from_value::<ElectronExport>(data).is_err());
    }
}

#[test]
fn existing_chat_message_contract_matches_schema_without_rejecting_legacy_extras() {
    let required = [
        "id",
        "ownerId",
        "conversationId",
        "senderId",
        "targetId",
        "kind",
        "text",
        "createdAt",
        "sequence",
        "delivery",
    ];
    let properties = [
        "id",
        "ownerId",
        "conversationId",
        "senderId",
        "targetId",
        "kind",
        "text",
        "createdAt",
        "sequence",
        "delivery",
        "file",
    ];
    let mut data = record();
    data["messages"][0]["legacyExtra"] = json!(true);
    assert!(serde_json::from_value::<ElectronExport>(data.clone()).is_ok());
    for field in required {
        let mut missing = data.clone();
        missing["messages"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(serde_json::from_value::<ElectronExport>(missing).is_err());
    }
    assert_eq!(
        serde_json::to_value(&serde_json::from_value::<ElectronExport>(data).unwrap().messages[0])
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        properties.into_iter().collect::<BTreeSet<_>>()
    );
}
